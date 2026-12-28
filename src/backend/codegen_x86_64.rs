//! Ultra-Fast Direct Linux x86_64 (AMD64) ELF64 & Zero-Disk `mmap` JIT Backend.
//!
//! Compiles Axiom modules directly into standalone 64-bit Linux x86_64 ELF64 executables
//! (`axiom build --target x86_64-fast`) AND executes in-process via Linux `mmap(RWX)` (`--jit`)
//! in **sub-millisecond time** with **ZERO LLVM, ZERO `gcc`, ZERO `ld`, ZERO `libc`**!
//!
//! Pipeline:
//!   1. Zero-Cost Monomorphization (`mono::specialize_module`: generics `fn<T>` + algebraic `effect`/`handle`)
//!   2. E-Graph + Z3 Closed-Form O(n)/O(n^2) -> O(1) + General k-th Order O(log n) Matrix Fast-Pow
//!   3. Direct System V AMD64 Machine Code Emission:
//!      - 16-byte stack-aligned frames (`[RBP - 8*(slot+1)]`)
//!      - Full 64-bit integer arithmetic (`ADD`/`SUB`/`IMUL`/`DIV`/`IDIV`/shifts/bitwise)
//!      - Native IEEE-754 `f64` SSE2 hardware FP (`MOVQ`/`ADDSD`/`SUBSD`/`MULSD`/`DIVSD`/`UCOMISD`)
//!      - Direct `struct` & `enum`/`match` support + Tail-Call Elimination (TCO)
//!      - PC-relative `LEA RSI, [RIP + rel32]` string pool + raw Linux `SYSCALL` (`SYS_write`/`SYS_exit`)
//!   4. Standalone 64-bit ELF64 Executable Packaging (`\x7fELF`, `EM_X86_64`, single `PT_LOAD` RX segment)

use crate::ast::*;
use crate::codegen_arm64::Arm64JitResult;
use crate::egraph::{optimize_module, OptStats};
use crate::mono::specialize_module;
use std::collections::{BTreeMap, BTreeSet, HashMap};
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
}

#[derive(Debug, Clone)]
pub struct X86JitCompiled {
    pub bytes: Vec<u8>,
    pub pinned_strings: Vec<std::ffi::CString>,
    pub main_kind_tag: u8, // 0=u64, 1=i64, 2=f64, 3=bool
    pub compile_us: u128,
    pub opt_stats: OptStats,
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

    fn is_float(self) -> bool {
        matches!(self, ValKind::Float)
    }
}

fn count_slots_expr(e: &Expr) -> usize {
    match e {
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => count_slots_expr(cond) + count_slots_block(then_blk) + count_slots_block(else_blk),
        Expr::Match {
            scrutinee, arms, ..
        } => {
            1 + count_slots_expr(scrutinee)
                + arms
                    .iter()
                    .map(|a| {
                        let b =
                            matches!(&a.pattern, Pattern::Variant { bind: Some(_), .. }) as usize;
                        b + count_slots_expr(&a.body)
                    })
                    .sum::<usize>()
        }
        Expr::Binary { lhs, rhs, .. } => count_slots_expr(lhs) + count_slots_expr(rhs),
        Expr::Unary { expr, .. } | Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => {
            count_slots_expr(expr)
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            args.iter().map(|a| count_slots_expr(&a.expr)).sum()
        }
        _ => 0,
    }
}

fn count_slots_block(blk: &Block) -> usize {
    let mut n = 0usize;
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. } => n += 1 + count_slots_expr(value),
            Stmt::Assign { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                n += count_slots_expr(value)
            }
            Stmt::Return { value: Some(v), .. } => n += count_slots_expr(v),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                n += count_slots_expr(cond)
                    + count_slots_block(then_blk)
                    + else_blk.as_ref().map_or(0, count_slots_block);
            }
            Stmt::While { cond, body, .. } => n += count_slots_expr(cond) + count_slots_block(body),
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => n += 2 + count_slots_expr(start) + count_slots_expr(end) + count_slots_block(body),
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } => {
                n += count_slots_block(body);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        n += count_slots_expr(t);
    }
    n
}

struct X86Emitter {
    code: Vec<u8>,
    fn_offsets: HashMap<String, usize>,
    fn_ret_kind: BTreeMap<String, ValKind>,
    fn_param_counts: HashMap<String, usize>,
    variant_tags: BTreeMap<(String, String), i64>,
    call_patches: Vec<(usize, String)>, // offset of rel32 inside E8 rel32
    str_patches: Vec<(usize, Vec<u8>)>, // offset of rel32 inside 48 8D 35 rel32 (LEA RSI)
    needs_print_u64: bool,
    needs_print_i64: bool,
    jit_mode: bool,
    pinned_strings: Vec<std::ffi::CString>,

    // Per-function state
    cur_fn_name: String,
    cur_fn_body_start: usize,
    cur_fn_default_kind: ValKind,
    scopes: Vec<HashMap<String, (usize, ValKind)>>,
    vec_vars: BTreeSet<String>,
    vec_f64_vars: BTreeSet<String>,
    vec_str_vars: BTreeSet<String>,
    map_vars: BTreeSet<String>,
    smap_vars: BTreeSet<String>,
    chan_vars: BTreeSet<String>,
    tensor_vars: BTreeSet<String>,
    next_slot: usize,
}

impl X86Emitter {
    fn new(m: &Module) -> Result<Self, String> {
        let mut fn_ret_kind = BTreeMap::new();
        let mut fn_param_counts = HashMap::new();
        let mut variant_tags = BTreeMap::new();

        for item in &m.items {
            match item {
                Item::Table(t) => {
                    return Err(format!(
                        "`x86_64-fast` backend does not support SoA table `{}` yet — use `axiom build`",
                        t.name
                    ));
                }
                Item::ExternFn(ef) => {
                    return Err(format!(
                        "`x86_64-fast` backend does not support extern fn `{}` — use `axiom build`",
                        ef.name
                    ));
                }
                Item::Typestate(ts) => {
                    for (idx, v) in ts.variants.iter().enumerate() {
                        if !v.fields.is_empty() {
                            return Err(format!(
                                "`x86_64-fast` backend supports fieldless enum variants (`{}::{}` has payload) — use `axiom build`",
                                ts.name, v.name
                            ));
                        }
                        variant_tags.insert((ts.name.clone(), v.name.clone()), idx as i64);
                    }
                }
                Item::Fn(f) => {
                    if !f.type_params.is_empty() {
                        continue;
                    }
                    fn_ret_kind.insert(f.name.clone(), ValKind::from_type(&f.ret_ty));
                    fn_param_counts.insert(f.name.clone(), f.params.len());
                }
                _ => {}
            }
        }

        Ok(Self {
            code: Vec::with_capacity(1024),
            fn_offsets: HashMap::new(),
            fn_ret_kind,
            fn_param_counts,
            variant_tags,
            call_patches: Vec::new(),
            str_patches: Vec::new(),
            needs_print_u64: false,
            needs_print_i64: false,
            jit_mode: false,
            pinned_strings: Vec::new(),
            cur_fn_name: String::new(),
            cur_fn_body_start: 0,
            cur_fn_default_kind: ValKind::Unsigned,
            scopes: Vec::new(),
            vec_vars: BTreeSet::new(),
            vec_f64_vars: BTreeSet::new(),
            vec_str_vars: BTreeSet::new(),
            map_vars: BTreeSet::new(),
            smap_vars: BTreeSet::new(),
            chan_vars: BTreeSet::new(),
            tensor_vars: BTreeSet::new(),
            next_slot: 0,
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
            self.emit(&[0xb8]); // MOV EAX, imm32 (zero-extends to RAX)
            self.emit_u32(val as u32);
        } else {
            self.emit(&[0x48, 0xb8]); // MOV RAX, imm64
            self.emit_u64(val);
        }
    }

    fn slot_disp(slot: usize) -> i32 {
        -((slot as i32 + 1) * 8)
    }

    fn emit_load_slot(&mut self, slot: usize) {
        // Hardware callee-saved register allocation for hot slots 0..4 (`RBX`, `R12`..`R15`)!
        match slot {
            0 => self.emit(&[0x48, 0x89, 0xd8]), // MOV RAX, RBX
            1 => self.emit(&[0x4c, 0x89, 0xe0]), // MOV RAX, R12
            2 => self.emit(&[0x4c, 0x89, 0xe8]), // MOV RAX, R13
            3 => self.emit(&[0x4c, 0x89, 0xf0]), // MOV RAX, R14
            4 => self.emit(&[0x4c, 0x89, 0xf8]), // MOV RAX, R15
            _ => {
                self.emit(&[0x48, 0x8b, 0x85]); // MOV RAX, [RBP + disp32]
                self.emit_i32(Self::slot_disp(slot));
            }
        }
    }

    fn emit_store_slot(&mut self, slot: usize) {
        match slot {
            0 => self.emit(&[0x48, 0x89, 0xc3]), // MOV RBX, RAX
            1 => self.emit(&[0x49, 0x89, 0xc4]), // MOV R12, RAX
            2 => self.emit(&[0x49, 0x89, 0xc5]), // MOV R13, RAX
            3 => self.emit(&[0x49, 0x89, 0xc6]), // MOV R14, RAX
            4 => self.emit(&[0x49, 0x89, 0xc7]), // MOV R15, RAX
            _ => {
                self.emit(&[0x48, 0x89, 0x85]); // MOV [RBP + disp32], RAX
                self.emit_i32(Self::slot_disp(slot));
            }
        }
    }

    /// Push RAX preserving 16-byte stack alignment (sub rsp, 8; push rax).
    fn emit_push_aligned_rax(&mut self) {
        self.emit(&[0x48, 0x83, 0xec, 0x08, 0x50]); // SUB RSP, 8; PUSH RAX
    }

    /// Pop into RCX restoring 16-byte stack alignment (pop rcx; add rsp, 8).
    fn emit_pop_aligned_rcx(&mut self) {
        self.emit(&[0x59, 0x48, 0x83, 0xc4, 0x08]); // POP RCX; ADD RSP, 8
    }

    fn emit_epilogue(&mut self) {
        // Restore callee-saved hardware registers RBX, R12..R15 saved at [RBP - 8..-40]
        self.emit(&[0x48, 0x8b, 0x5d, 0xf8]); // MOV RBX, [RBP - 8]
        self.emit(&[0x4c, 0x8b, 0x65, 0xf0]); // MOV R12, [RBP - 16]
        self.emit(&[0x4c, 0x8b, 0x6d, 0xe8]); // MOV R13, [RBP - 24]
        self.emit(&[0x4c, 0x8b, 0x75, 0xe0]); // MOV R14, [RBP - 32]
        self.emit(&[0x4c, 0x8b, 0x7d, 0xd8]); // MOV R15, [RBP - 40]
        self.emit(&[0x48, 0x89, 0xec, 0x5d, 0xc3]); // MOV RSP, RBP; POP RBP; RET
    }

    fn emit_jmp_placeholder(&mut self) -> usize {
        self.emit(&[0xe9]);
        let p = self.code.len();
        self.emit_i32(0);
        p
    }

    fn emit_je_zero_placeholder(&mut self) -> usize {
        self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x84]); // TEST RAX, RAX; JE rel32
        let p = self.code.len();
        self.emit_i32(0);
        p
    }

    fn emit_jne_zero_placeholder(&mut self) -> usize {
        self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x85]); // TEST RAX, RAX; JNE rel32
        let p = self.code.len();
        self.emit_i32(0);
        p
    }

    fn lookup_var(&self, name: &str) -> Option<(usize, ValKind)> {
        for scope in self.scopes.iter().rev() {
            if let Some(&info) = scope.get(name) {
                return Some(info);
            }
        }
        None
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
            Expr::Call { callee, .. } => self
                .fn_ret_kind
                .get(callee)
                .copied()
                .unwrap_or(self.cur_fn_default_kind),
            Expr::Unary { op, expr, .. } => match op {
                UnaryOp::Not => ValKind::Bool,
                UnaryOp::Neg => {
                    if self.expr_kind(expr).is_float() {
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
                    && (method == "get" || method == "sum"))
                || (self.tensor_vars.contains(receiver)
                    && matches!(method.as_str(), "get" | "sum" | "mse_loss")) =>
            {
                ValKind::Float
            }
            Expr::MethodCall {
                receiver, method, ..
            } if (receiver == "Str" && (method == "eq" || method == "contains"))
                || ((self.map_vars.contains(receiver) || self.smap_vars.contains(receiver))
                    && method == "has") =>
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

    fn emit_write_literal(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        // Linux x86_64 SYS_write(fd=1, buf=RIP+rel32, len)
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
        // Input: RDI = integer value. Prints decimal to stdout via raw Linux SYS_write.
        // Uses 32-byte stack buffer; preserves RBX/R12..R15 by using only caller-saved RAX/RCX/RDX/RSI/RDI/R8/R9/R10/R11!
        self.emit(&[0x55, 0x48, 0x89, 0xe5]); // PUSH RBP; MOV RBP, RSP
        self.emit(&[0x48, 0x83, 0xec, 0x20]); // SUB RSP, 32
        self.emit(&[0x4c, 0x8d, 0x44, 0x24, 0x20]); // LEA R8, [RSP + 32] (write cursor)
        self.emit(&[0x4d, 0x89, 0xc1]); // MOV R9, R8 (buffer end)
        self.emit(&[0x48, 0x89, 0xf8]); // MOV RAX, RDI
        self.emit(&[0x45, 0x31, 0xdb]); // XOR R11D, R11D (neg flag = 0)
        if signed {
            // TEST RAX, RAX; JNS +6; MOV R11D, 1; NEG RAX
            self.emit(&[0x48, 0x85, 0xc0]);
            self.emit(&[0x79, 0x09]); // JNS +9 (skip 6-byte MOV R11D,1 + 3-byte NEG RAX)
            self.emit(&[0x41, 0xbb, 0x01, 0x00, 0x00, 0x00]); // MOV R11D, 1 (6 bytes)
            self.emit(&[0x48, 0xf7, 0xd8]); // NEG RAX (3 bytes)
        }
        self.emit(&[0x41, 0xba, 0x0a, 0x00, 0x00, 0x00]); // MOV R10D, 10
        let loop_top = self.code.len();
        self.emit(&[0x31, 0xd2]); // XOR EDX, EDX
        self.emit(&[0x49, 0xf7, 0xf2]); // DIV R10 (RAX = q, RDX = r)
        self.emit(&[0x80, 0xc2, 0x30]); // ADD DL, '0'
        self.emit(&[0x49, 0xff, 0xc8]); // DEC R8
        self.emit(&[0x41, 0x88, 0x10]); // MOV [R8], DL
        self.emit(&[0x48, 0x85, 0xc0]); // TEST RAX, RAX
        self.emit(&[0x0f, 0x85]); // JNE loop_top
        let jp = self.code.len();
        self.emit_i32(0);
        self.patch_rel32(jp, loop_top);

        if signed {
            self.emit(&[0x45, 0x85, 0xdb]); // TEST R11D, R11D
            self.emit(&[0x74, 0x07]); // JE +7 (skip DEC R8 (3) + MOV BYTE [R8], '-' (4))
            self.emit(&[0x49, 0xff, 0xc8]); // DEC R8 (3 bytes)
            self.emit(&[0x41, 0xc6, 0x00, 0x2d]); // MOV BYTE [R8], '-' (4 bytes)
        }
        // SYS_write(1, R8, R9 - R8)
        self.emit(&[0xb8, 0x01, 0x00, 0x00, 0x00]); // MOV EAX, 1
        self.emit(&[0xbf, 0x01, 0x00, 0x00, 0x00]); // MOV EDI, 1
        self.emit(&[0x4c, 0x89, 0xc6]); // MOV RSI, R8
        self.emit(&[0x4c, 0x89, 0xca]); // MOV RDX, R9
        self.emit(&[0x4c, 0x29, 0xc2]); // SUB RDX, R8
        self.emit(&[0x0f, 0x05]); // SYSCALL
        self.emit(&[0x48, 0x89, 0xec, 0x5d, 0xc3]); // MOV RSP, RBP; POP RBP; RET (helper preserves RBX/R12..R15)
    }

    fn emit_start_stub(&mut self, main_kind: ValKind) {
        // ELF64 `_start`: align RSP, CALL main, print `[Axiom x86_64 Fast] <val>\n`, SYS_exit(0)
        self.emit(&[0x48, 0x83, 0xe4, 0xf0]); // AND RSP, -16
        self.emit(&[0xe8]); // CALL main
        let p = self.code.len();
        self.emit_i32(0);
        self.call_patches.push((p, "main".to_string()));
        self.emit(&[0x48, 0x89, 0xc3]); // MOV RBX, RAX (preserve return value across SYS_write)
        self.emit_write_literal(b"[Axiom x86_64 Fast] ");
        self.emit(&[0x48, 0x89, 0xdf]); // MOV RDI, RBX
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
        self.emit(&[0xb8, 0x3c, 0x00, 0x00, 0x00]); // MOV EAX, 60 (SYS_exit)
        self.emit(&[0x31, 0xff]); // XOR EDI, EDI
        self.emit(&[0x0f, 0x05]); // SYSCALL
    }

    fn emit_jit_entry_stub(&mut self) {
        self.emit(&[0x55, 0x48, 0x89, 0xe5]); // PUSH RBP; MOV RBP, RSP
        self.emit(&[0xe8]); // CALL main
        let p = self.code.len();
        self.emit_i32(0);
        self.call_patches.push((p, "main".to_string()));
        self.emit(&[0x5d, 0xc3]); // POP RBP; RET
    }

    fn emit_float_binop(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr) -> Result<(), String> {
        self.emit_expr(lhs)?;
        self.emit_push_aligned_rax();
        self.emit_expr(rhs)?;
        self.emit_pop_aligned_rcx();
        // RCX = lhs bits, RAX = rhs bits
        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc1]); // MOVQ XMM0, RCX
        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc8]); // MOVQ XMM1, RAX
        match op {
            BinOp::Add => {
                self.emit(&[0xf2, 0x0f, 0x58, 0xc1]); // ADDSD XMM0, XMM1
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
            }
            BinOp::Sub => {
                self.emit(&[0xf2, 0x0f, 0x5c, 0xc1]); // SUBSD XMM0, XMM1
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
            }
            BinOp::Mul => {
                self.emit(&[0xf2, 0x0f, 0x59, 0xc1]); // MULSD XMM0, XMM1
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
            }
            BinOp::Div => {
                self.emit(&[0xf2, 0x0f, 0x5e, 0xc1]); // DIVSD XMM0, XMM1
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                self.emit(&[0x66, 0x0f, 0x2e, 0xc1]); // UCOMISD XMM0, XMM1
                let setcc = match op {
                    BinOp::Eq => 0x94,
                    BinOp::Ne => 0x95,
                    BinOp::Lt => 0x92,
                    BinOp::Le => 0x96,
                    BinOp::Gt => 0x97,
                    BinOp::Ge => 0x93,
                    _ => unreachable!(),
                };
                self.emit(&[0x0f, setcc, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]); // SETcc AL; MOVZX RAX, AL
            }
            _ => return Err(format!("unsupported float op `{:?}` in x86_64 backend", op)),
        }
        Ok(())
    }

    fn emit_expr(&mut self, expr: &Expr) -> Result<(), String> {
        match expr {
            Expr::IntLit(v, _) => {
                self.emit_imm64_rax(*v as u64);
                Ok(())
            }
            Expr::FloatLit(bits, _) => {
                self.emit_imm64_rax(*bits);
                Ok(())
            }
            Expr::BoolLit(b, _) => {
                self.emit_imm64_rax(u64::from(*b));
                Ok(())
            }
            Expr::UnitLit(_) => {
                self.emit_imm64_rax(0);
                Ok(())
            }
            Expr::StrLit(s, _) if self.jit_mode => {
                let cs = std::ffi::CString::new(s.as_str()).unwrap_or_default();
                let ptr = cs.as_ptr() as usize as u64;
                self.pinned_strings.push(cs);
                self.emit_imm64_rax(ptr);
                Ok(())
            }
            Expr::Var(name, _) => {
                let (slot, _) = self
                    .lookup_var(name)
                    .ok_or_else(|| format!("undefined variable `{}` in x86_64 backend", name))?;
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
                        "`x86_64-fast` does not support payload variant `{}::{}`",
                        typestate, variant
                    ));
                }
                let tag = self
                    .variant_tags
                    .get(&(typestate.clone(), variant.clone()))
                    .copied()
                    .ok_or_else(|| format!("unknown variant `{}::{}`", typestate, variant))?;
                self.emit_imm64_rax(tag as u64);
                Ok(())
            }
            Expr::Unary { op, expr, .. } => {
                let is_float = self.expr_kind(expr).is_float();
                self.emit_expr(expr)?;
                match op {
                    UnaryOp::Neg => {
                        if is_float {
                            self.emit(&[0x48, 0xba]); // MOV RDX, 0x8000_0000_0000_0000
                            self.emit_u64(0x8000_0000_0000_0000);
                            self.emit(&[0x48, 0x31, 0xd0]); // XOR RAX, RDX
                        } else {
                            self.emit(&[0x48, 0xf7, 0xd8]); // NEG RAX
                        }
                    }
                    UnaryOp::Not => {
                        self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x94, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                    }
                }
                Ok(())
            }
            Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => self.emit_expr(expr),
            Expr::Binary { op, lhs, rhs, .. } => {
                if *op == BinOp::And {
                    self.emit_expr(lhs)?;
                    self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                    let j_end = self.emit_je_zero_placeholder();
                    self.emit_expr(rhs)?;
                    self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                    let end = self.code.len();
                    self.patch_rel32(j_end, end);
                    return Ok(());
                }
                if *op == BinOp::Or {
                    self.emit_expr(lhs)?;
                    self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                    let j_end = self.emit_jne_zero_placeholder();
                    self.emit_expr(rhs)?;
                    self.emit(&[0x48, 0x85, 0xc0, 0x0f, 0x95, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                    let end = self.code.len();
                    self.patch_rel32(j_end, end);
                    return Ok(());
                }
                if self.expr_kind(lhs).is_float() || self.expr_kind(rhs).is_float() {
                    return self.emit_float_binop(*op, lhs, rhs);
                }

                let signed = self.expr_kind(lhs).is_signed() || self.expr_kind(rhs).is_signed();
                self.emit_expr(lhs)?;
                self.emit_push_aligned_rax();
                self.emit_expr(rhs)?;
                self.emit_pop_aligned_rcx();
                // LHS in RCX, RHS in RAX!
                match op {
                    BinOp::Add => self.emit(&[0x48, 0x01, 0xc8]), // ADD RAX, RCX
                    BinOp::Sub => self.emit(&[0x48, 0x29, 0xc1, 0x48, 0x89, 0xc8]), // SUB RCX, RAX; MOV RAX, RCX
                    BinOp::Mul => self.emit(&[0x48, 0x0f, 0xaf, 0xc1]),             // IMUL RAX, RCX
                    BinOp::Div => {
                        self.emit(&[0x49, 0x89, 0xc2, 0x48, 0x89, 0xc8]); // MOV R10, RAX; MOV RAX, RCX
                        if signed {
                            self.emit(&[0x48, 0x99, 0x49, 0xf7, 0xfa]); // CQO; IDIV R10
                        } else {
                            self.emit(&[0x31, 0xd2, 0x49, 0xf7, 0xf2]); // XOR EDX, EDX; DIV R10
                        }
                    }
                    BinOp::Mod => {
                        self.emit(&[0x49, 0x89, 0xc2, 0x48, 0x89, 0xc8]);
                        if signed {
                            self.emit(&[0x48, 0x99, 0x49, 0xf7, 0xfa]);
                        } else {
                            self.emit(&[0x31, 0xd2, 0x49, 0xf7, 0xf2]);
                        }
                        self.emit(&[0x48, 0x89, 0xd0]); // MOV RAX, RDX
                    }
                    BinOp::BitAnd => self.emit(&[0x48, 0x21, 0xc8]),
                    BinOp::BitOr => self.emit(&[0x48, 0x09, 0xc8]),
                    BinOp::BitXor => self.emit(&[0x48, 0x31, 0xc8]),
                    BinOp::Shl => self.emit(&[0x48, 0x91, 0x48, 0xd3, 0xe0]), // XCHG RAX, RCX; SHL RAX, CL
                    BinOp::Shr => {
                        self.emit(&[0x48, 0x91]);
                        if signed {
                            self.emit(&[0x48, 0xd3, 0xf8]); // SAR RAX, CL
                        } else {
                            self.emit(&[0x48, 0xd3, 0xe8]); // SHR RAX, CL
                        }
                    }
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                        let setcc = match (op, signed) {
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
                        self.emit(&[0x0f, setcc, 0xc0, 0x48, 0x0f, 0xb6, 0xc0]);
                    }
                    BinOp::And | BinOp::Or => unreachable!(),
                }
                Ok(())
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if receiver == "Console" && method == "print" => {
                for (idx, a) in args.iter().enumerate() {
                    if idx > 0 {
                        self.emit_write_literal(b" ");
                    }
                    if let Expr::StrLit(s, _) = &a.expr {
                        self.emit_write_literal(s.as_bytes());
                    } else {
                        let k = self.expr_kind(&a.expr);
                        self.emit_expr(&a.expr)?;
                        self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX
                        let helper = if k.is_signed() {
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
                self.emit_write_literal(b"\n");
                self.emit_imm64_rax(0);
                Ok(())
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if self.jit_mode => self.emit_jit_runtime_method(receiver, method, args),
            Expr::Call { callee, args, .. } => {
                let Some(&arity) = self.fn_param_counts.get(callee) else {
                    return Err(format!(
                        "`x86_64-fast` backend cannot call unknown fn `{}`",
                        callee
                    ));
                };
                if arity != args.len() || args.len() > 6 {
                    return Err(format!(
                        "`x86_64-fast` backend supports up to 6 arguments (`{}` has {})",
                        callee,
                        args.len()
                    ));
                }
                // Evaluate args pushing each onto 16-byte-aligned slots, then pop into System V regs!
                for a in args {
                    self.emit_expr(&a.expr)?;
                    self.emit_push_aligned_rax();
                }
                for ri in (0..args.len()).rev() {
                    match ri {
                        0 => self.emit(&[0x5f]),       // POP RDI
                        1 => self.emit(&[0x5e]),       // POP RSI
                        2 => self.emit(&[0x5a]),       // POP RDX
                        3 => self.emit(&[0x59]),       // POP RCX
                        4 => self.emit(&[0x41, 0x58]), // POP R8
                        5 => self.emit(&[0x41, 0x59]), // POP R9
                        _ => unreachable!(),
                    }
                    self.emit(&[0x48, 0x83, 0xc4, 0x08]); // ADD RSP, 8
                }
                self.emit(&[0xe8]); // CALL callee
                let p = self.code.len();
                self.emit_i32(0);
                self.call_patches.push((p, callee.clone()));
                Ok(())
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.emit_expr(cond)?;
                let j_else = self.emit_je_zero_placeholder();
                self.emit_block_value(then_blk)?;
                let j_end = self.emit_jmp_placeholder();
                let else_pos = self.code.len();
                self.patch_rel32(j_else, else_pos);
                self.emit_block_value(else_blk)?;
                let end_pos = self.code.len();
                self.patch_rel32(j_end, end_pos);
                Ok(())
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let sk = self.expr_kind(scrutinee);
                let sslot = self.alloc_slot(None, sk);
                self.emit_expr(scrutinee)?;
                self.emit_store_slot(sslot);
                let mut end_jmps = Vec::new();
                for arm in arms {
                    match &arm.pattern {
                        Pattern::Wildcard => {
                            self.emit_expr(&arm.body)?;
                            end_jmps.push(self.emit_jmp_placeholder());
                            break;
                        }
                        Pattern::Int(v) => {
                            self.emit_load_slot(sslot);
                            self.emit_push_aligned_rax();
                            self.emit_imm64_rax(*v as u64);
                            self.emit_pop_aligned_rcx();
                            self.emit(&[0x48, 0x39, 0xc1, 0x0f, 0x85]); // CMP RCX, RAX; JNE next
                            let j_next = self.code.len();
                            self.emit_i32(0);
                            self.emit_expr(&arm.body)?;
                            end_jmps.push(self.emit_jmp_placeholder());
                            let next_pos = self.code.len();
                            self.patch_rel32(j_next, next_pos);
                        }
                        Pattern::Bool(b) => {
                            self.emit_load_slot(sslot);
                            self.emit(&[0x48, 0x83, 0xf8, u8::from(*b), 0x0f, 0x85]);
                            let j_next = self.code.len();
                            self.emit_i32(0);
                            self.emit_expr(&arm.body)?;
                            end_jmps.push(self.emit_jmp_placeholder());
                            let next_pos = self.code.len();
                            self.patch_rel32(j_next, next_pos);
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
                                    format!("unknown variant `{}::{}`", typestate, variant)
                                })?;
                            self.emit_load_slot(sslot);
                            self.emit_push_aligned_rax();
                            self.emit_imm64_rax(tag as u64);
                            self.emit_pop_aligned_rcx();
                            self.emit(&[0x48, 0x39, 0xc1, 0x0f, 0x85]);
                            let j_next = self.code.len();
                            self.emit_i32(0);
                            self.scopes.push(HashMap::new());
                            if let Some(bname) = bind {
                                let bslot = self.alloc_slot(Some(bname), sk);
                                self.emit_load_slot(sslot);
                                self.emit_store_slot(bslot);
                            }
                            self.emit_expr(&arm.body)?;
                            self.scopes.pop();
                            end_jmps.push(self.emit_jmp_placeholder());
                            let next_pos = self.code.len();
                            self.patch_rel32(j_next, next_pos);
                        }
                    }
                }
                let end_pos = self.code.len();
                for j in end_jmps {
                    self.patch_rel32(j, end_pos);
                }
                Ok(())
            }
            Expr::Comptime { expr: inner, .. } | Expr::Try { expr: inner, .. } => {
                self.emit_expr(inner)
            }
            other => Err(format!(
                "`x86_64-fast` backend does not support `{:?}` — use `axiom build`",
                std::mem::discriminant(other)
            )),
        }
    }

    fn try_emit_tail_call(&mut self, expr: &Expr) -> Result<bool, String> {
        if let Expr::Call { callee, args, .. } = expr {
            if callee == &self.cur_fn_name && args.len() <= 6 {
                for a in args {
                    self.emit_expr(&a.expr)?;
                    self.emit_push_aligned_rax();
                }
                for pi in (0..args.len()).rev() {
                    self.emit(&[0x58, 0x48, 0x83, 0xc4, 0x08]); // POP RAX; ADD RSP, 8
                    self.emit_store_slot(pi);
                }
                let j = self.emit_jmp_placeholder();
                self.patch_rel32(j, self.cur_fn_body_start);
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
        let kind = ty
            .map(ValKind::from_type)
            .unwrap_or_else(|| self.expr_kind(value));
        let is_vec = matches!(ty, Some(TypeExpr::Named(n)) if n == "Vec")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if receiver == "Vec" && method == "new");
        let is_vec_f64 = matches!(ty, Some(TypeExpr::Named(n)) if n == "Vec<f64>")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if receiver == "Vec" && method == "new_f64");
        let is_vec_str = matches!(ty, Some(TypeExpr::Named(n)) if n == "Vec<str>")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if receiver == "Vec" && method == "new_str");
        let is_map = matches!(ty, Some(TypeExpr::Named(n)) if n == "Map")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if receiver == "Map" && method == "new");
        let is_smap = matches!(ty, Some(TypeExpr::Named(n)) if n == "Map<str,u64>")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if (receiver == "Map" && method == "new_str") || (receiver == "StrMap" && method == "new"));
        let is_chan = matches!(ty, Some(TypeExpr::Named(n)) if n == "Channel")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if receiver == "Channel" && method == "new");
        let is_tensor = matches!(ty, Some(TypeExpr::Named(n)) if n == "Tensor")
            || matches!(value, Expr::MethodCall { receiver, .. } if receiver == "Tensor")
            || matches!(value, Expr::MethodCall { receiver, method, .. } if self.tensor_vars.contains(receiver) && matches!(method.as_str(), "add" | "matmul" | "gelu" | "softmax" | "rmsnorm" | "backward_mse" | "linear_backward_w"));
        self.emit_expr(value)?;
        let slot = self.alloc_slot(Some(name), kind);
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
        }
        self.emit_store_slot(slot);
        Ok(())
    }

    fn emit_block_stmts(&mut self, blk: &Block) -> Result<(), String> {
        self.scopes.push(HashMap::new());
        for stmt in &blk.stmts {
            match stmt {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    self.emit_let_stmt(name, ty.as_ref(), value)?;
                }
                Stmt::Assign {
                    target, op, value, ..
                } => {
                    let LValue::Var(name, _) = target else {
                        return Err("`x86_64-fast` only supports local variable assignment".into());
                    };
                    let (slot, kind) = self
                        .lookup_var(name)
                        .ok_or_else(|| format!("undefined variable `{}`", name))?;
                    match op {
                        AssignOp::Assign => {
                            self.emit_expr(value)?;
                            self.emit_store_slot(slot);
                        }
                        AssignOp::AddAssign | AssignOp::SubAssign => {
                            let is_add = *op == AssignOp::AddAssign;
                            self.emit_load_slot(slot);
                            self.emit_push_aligned_rax();
                            self.emit_expr(value)?;
                            self.emit_pop_aligned_rcx();
                            if kind.is_float() {
                                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc1]);
                                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc8]);
                                self.emit(if is_add {
                                    &[0xf2, 0x0f, 0x58, 0xc1]
                                } else {
                                    &[0xf2, 0x0f, 0x5c, 0xc1]
                                });
                                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
                            } else if is_add {
                                self.emit(&[0x48, 0x01, 0xc8]);
                            } else {
                                self.emit(&[0x48, 0x29, 0xc1, 0x48, 0x89, 0xc8]);
                            }
                            self.emit_store_slot(slot);
                        }
                    }
                }
                Stmt::Return { value, .. } => {
                    if let Some(v) = value {
                        if !self.try_emit_tail_call(v)? {
                            self.emit_expr(v)?;
                            self.emit_epilogue();
                        }
                    } else {
                        self.emit_imm64_rax(0);
                        self.emit_epilogue();
                    }
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.emit_expr(cond)?;
                    let j_false = self.emit_je_zero_placeholder();
                    self.emit_block_stmts(then_blk)?;
                    if let Some(t) = &then_blk.tail {
                        self.emit_expr(t)?;
                    }
                    if let Some(eb) = else_blk {
                        let j_end = self.emit_jmp_placeholder();
                        let else_pos = self.code.len();
                        self.patch_rel32(j_false, else_pos);
                        self.emit_block_stmts(eb)?;
                        if let Some(t) = &eb.tail {
                            self.emit_expr(t)?;
                        }
                        let end_pos = self.code.len();
                        self.patch_rel32(j_end, end_pos);
                    } else {
                        let end_pos = self.code.len();
                        self.patch_rel32(j_false, end_pos);
                    }
                }
                Stmt::While { cond, body, .. } => {
                    let loop_top = self.code.len();
                    self.emit_expr(cond)?;
                    let j_exit = self.emit_je_zero_placeholder();
                    self.emit_block_stmts(body)?;
                    if let Some(t) = &body.tail {
                        self.emit_expr(t)?;
                    }
                    let back = self.emit_jmp_placeholder();
                    self.patch_rel32(back, loop_top);
                    let end_pos = self.code.len();
                    self.patch_rel32(j_exit, end_pos);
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
                    let signed =
                        self.expr_kind(start).is_signed() || self.expr_kind(end).is_signed();
                    let kind = if signed {
                        ValKind::Signed
                    } else {
                        ValKind::Unsigned
                    };
                    self.scopes.push(HashMap::new());
                    let vslot = self.alloc_slot(Some(var), kind);
                    let eslot = self.alloc_slot(None, kind);
                    self.emit_expr(start)?;
                    self.emit_store_slot(vslot);
                    self.emit_expr(end)?;
                    self.emit_store_slot(eslot);
                    let loop_top = self.code.len();
                    self.emit_load_slot(vslot);
                    self.emit(&[0x48, 0x89, 0xc1]); // MOV RCX, RAX
                    self.emit_load_slot(eslot);
                    self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX (var vs end)
                    self.emit(&[0x0f, if signed { 0x8d } else { 0x83 }]); // JGE / JAE exit
                    let j_exit = self.code.len();
                    self.emit_i32(0);
                    self.emit_block_stmts(body)?;
                    if let Some(t) = &body.tail {
                        self.emit_expr(t)?;
                    }
                    self.emit_load_slot(vslot);
                    self.emit(&[0x48, 0xff, 0xc0]); // INC RAX
                    self.emit_store_slot(vslot);
                    let back = self.emit_jmp_placeholder();
                    self.patch_rel32(back, loop_top);
                    let end_pos = self.code.len();
                    self.patch_rel32(j_exit, end_pos);
                    self.scopes.pop();
                }
                Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } => {
                    self.emit_block_stmts(body)?;
                }
                Stmt::ExprStmt { expr, .. } => {
                    self.emit_expr(expr)?;
                }
                Stmt::Fail { err_name, .. } => {
                    return Err(format!(
                        "`x86_64-fast` does not support `fail {}`",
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
        for stmt in &blk.stmts {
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
        if let Some(t) = &blk.tail {
            self.emit_expr(t)?;
        } else {
            self.emit_imm64_rax(0);
        }
        self.scopes.pop();
        Ok(())
    }

    fn emit_function(&mut self, f: &FnDef) -> Result<(), String> {
        if f.params.len() > 6 {
            return Err(format!(
                "`x86_64-fast` supports up to 6 parameters (`{}` has {})",
                f.name,
                f.params.len()
            ));
        }
        let f_off = self.code.len();
        self.fn_offsets.insert(f.name.clone(), f_off);

        let max_slot = (f.params.len() + count_slots_block(&f.body)).max(5);
        let frame_bytes = (max_slot * 8).div_ceil(16) * 16;

        self.cur_fn_name = f.name.clone();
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
        self.scopes.push(HashMap::new());
        self.vec_vars.clear();
        self.vec_f64_vars.clear();
        self.vec_str_vars.clear();
        self.map_vars.clear();
        self.smap_vars.clear();
        self.chan_vars.clear();
        self.tensor_vars.clear();
        self.next_slot = 0;

        // Prologue: PUSH RBP; MOV RBP, RSP; SUB RSP, frame_bytes; save RBX/R12..R15!
        self.emit(&[0x55, 0x48, 0x89, 0xe5]);
        self.emit(&[0x48, 0x81, 0xec]);
        self.emit_u32(frame_bytes as u32);
        self.emit(&[0x48, 0x89, 0x5d, 0xf8]); // MOV [RBP - 8], RBX
        self.emit(&[0x4c, 0x89, 0x65, 0xf0]); // MOV [RBP - 16], R12
        self.emit(&[0x4c, 0x89, 0x6d, 0xe8]); // MOV [RBP - 24], R13
        self.emit(&[0x4c, 0x89, 0x75, 0xe0]); // MOV [RBP - 32], R14
        self.emit(&[0x4c, 0x89, 0x7d, 0xd8]); // MOV [RBP - 40], R15

        // Load System V ABI register parameters into hardware-allocated slots 0..k
        for (pi, p) in f.params.iter().enumerate() {
            let kind = ValKind::from_type(&p.ty);
            let slot = self.alloc_slot(Some(&p.name), kind);
            if let TypeExpr::Named(n) = &p.ty {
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
                    "Map" => {
                        self.map_vars.insert(p.name.clone());
                    }
                    "Map<str,u64>" => {
                        self.smap_vars.insert(p.name.clone());
                    }
                    "Channel" => {
                        self.chan_vars.insert(p.name.clone());
                    }
                    "Tensor" => {
                        self.tensor_vars.insert(p.name.clone());
                    }
                    _ => {}
                }
            }
            match pi {
                0 => self.emit(&[0x48, 0x89, 0xf8]), // MOV RAX, RDI
                1 => self.emit(&[0x48, 0x89, 0xf0]), // MOV RAX, RSI
                2 => self.emit(&[0x48, 0x89, 0xd0]), // MOV RAX, RDX
                3 => self.emit(&[0x48, 0x89, 0xc8]), // MOV RAX, RCX
                4 => self.emit(&[0x4c, 0x89, 0xc0]), // MOV RAX, R8
                5 => self.emit(&[0x4c, 0x89, 0xc8]), // MOV RAX, R9
                _ => unreachable!(),
            }
            self.emit_store_slot(slot);
        }

        self.cur_fn_body_start = self.code.len();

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
                self.emit_epilogue();
            }
        } else {
            self.emit_imm64_rax(0);
            self.emit_epilogue();
        }
        Ok(())
    }

    fn emit_jit_c_call(&mut self, sym: &str, arg_exprs: &[&Expr]) -> Result<(), String> {
        let Some((addr, ret_f64)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym) else {
            return Err(format!("unknown x86_64 JIT runtime symbol `{}`", sym));
        };
        for e in arg_exprs {
            self.emit_expr(e)?;
            self.emit_push_aligned_rax();
        }
        for ri in (0..arg_exprs.len()).rev() {
            match ri {
                0 => self.emit(&[0x5f]),       // POP RDI
                1 => self.emit(&[0x5e]),       // POP RSI
                2 => self.emit(&[0x5a]),       // POP RDX
                3 => self.emit(&[0x59]),       // POP RCX
                4 => self.emit(&[0x41, 0x58]), // POP R8
                5 => self.emit(&[0x41, 0x59]), // POP R9
                _ => unreachable!(),
            }
            self.emit(&[0x48, 0x83, 0xc4, 0x08]); // ADD RSP, 8
        }
        self.emit(&[0x49, 0xbb]); // MOV R11, imm64
        self.emit_u64(addr);
        self.emit(&[0x41, 0xff, 0xd3]); // CALL R11
        if ret_f64 {
            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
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
            return Err(format!("unknown x86_64 JIT runtime symbol `{}`", sym));
        };
        let (slot, _) = self
            .lookup_var(recv_var)
            .ok_or_else(|| format!("undefined x86_64 JIT handle `{}`", recv_var))?;
        self.emit_load_slot(slot);
        self.emit_push_aligned_rax();
        for a in args {
            self.emit_expr(&a.expr)?;
            self.emit_push_aligned_rax();
        }
        let total = 1 + args.len();
        for ri in (0..total).rev() {
            match ri {
                0 => self.emit(&[0x5f]),
                1 => self.emit(&[0x5e]),
                2 => self.emit(&[0x5a]),
                3 => self.emit(&[0x59]),
                _ => unreachable!(),
            }
            self.emit(&[0x48, 0x83, 0xc4, 0x08]);
        }
        self.emit(&[0x49, 0xbb]); // MOV R11, imm64
        self.emit_u64(addr);
        self.emit(&[0x41, 0xff, 0xd3]); // CALL R11
        if ret_f64 {
            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
        }
        Ok(())
    }

    fn emit_jit_c_call_f64_last(
        &mut self,
        sym: &str,
        int_exprs: &[&Expr],
        f64_expr: &Expr,
    ) -> Result<(), String> {
        let Some((addr, ret_f64)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(sym) else {
            return Err(format!("unknown x86_64 JIT runtime symbol `{}`", sym));
        };
        for e in int_exprs {
            self.emit_expr(e)?;
            self.emit_push_aligned_rax();
        }
        self.emit_expr(f64_expr)?;
        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
        for ri in (0..int_exprs.len()).rev() {
            match ri {
                0 => self.emit(&[0x5f]),
                1 => self.emit(&[0x5e]),
                2 => self.emit(&[0x5a]),
                3 => self.emit(&[0x59]),
                _ => unreachable!(),
            }
            self.emit(&[0x48, 0x83, 0xc4, 0x08]);
        }
        self.emit(&[0x49, 0xbb]);
        self.emit_u64(addr);
        self.emit(&[0x41, 0xff, 0xd3]);
        if ret_f64 {
            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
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
            return Err(format!("unknown x86_64 JIT runtime symbol `{}`", sym));
        };
        let (slot, _) = self
            .lookup_var(recv_var)
            .ok_or_else(|| format!("undefined x86_64 JIT handle `{}`", recv_var))?;
        self.emit_load_slot(slot);
        self.emit_push_aligned_rax();
        for a in int_args {
            self.emit_expr(&a.expr)?;
            self.emit_push_aligned_rax();
        }
        self.emit_expr(&f64_arg.expr)?;
        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
        let total = 1 + int_args.len();
        for ri in (0..total).rev() {
            match ri {
                0 => self.emit(&[0x5f]),
                1 => self.emit(&[0x5e]),
                2 => self.emit(&[0x5a]),
                3 => self.emit(&[0x59]),
                _ => unreachable!(),
            }
            self.emit(&[0x48, 0x83, 0xc4, 0x08]);
        }
        self.emit(&[0x49, 0xbb]);
        self.emit_u64(addr);
        self.emit(&[0x41, 0xff, 0xd3]);
        if ret_f64 {
            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]);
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
            ("Channel", "new") => self.emit_jit_c_call("axiom_chan_new", &[]),
            ("Net", "http_serve") => self.emit_jit_c_call("axiom_net_http_serve_bg", &exprs),
            ("Net", "http_get") => self.emit_jit_c_call("axiom_net_http_get", &exprs),
            ("Tensor", "zeros") => self.emit_jit_c_call("axiom_tensor_zeros", &exprs),
            ("Tensor", "fill") if exprs.len() == 3 => {
                self.emit_jit_c_call_f64_last("axiom_tensor_fill", &exprs[0..2], exprs[2])
            }
            ("Tensor", "arange") => self.emit_jit_c_call("axiom_tensor_arange", &exprs),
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
            ("Fs", "read_text") => self.emit_jit_c_call("axiom_fs_read_text", &exprs),
            ("Fs", "write_text") => self.emit_jit_c_call("axiom_fs_write_text", &exprs),
            ("Json", "get_u64") => self.emit_jit_c_call("axiom_json_get_u64", &exprs),
            ("Json", "get_str") => self.emit_jit_c_call("axiom_json_get_str", &exprs),
            (r, m) if self.vec_vars.contains(r) || self.vec_str_vars.contains(r) => {
                let sym = match m {
                    "push" => "axiom_vec_push",
                    "get" => "axiom_vec_get",
                    "set" => "axiom_vec_set",
                    "len" => "axiom_vec_len",
                    "pop" => "axiom_vec_pop",
                    "sum" => "axiom_vec_sum",
                    _ => return Err(format!("unknown Vec method `{}.{}` in x86_64 --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.vec_f64_vars.contains(r) => {
                let sym = match m {
                    "push" => "axiom_vec_push",
                    "get" => "axiom_vec_get",
                    "set" => "axiom_vec_set",
                    "len" => "axiom_vec_len",
                    "sum" => "axiom_vec_sum_f64",
                    _ => {
                        return Err(format!(
                            "unknown Vec<f64> method `{}.{}` in x86_64 --jit",
                            r, m
                        ))
                    }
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
                    _ => return Err(format!("unknown Map method `{}.{}` in x86_64 --jit", r, m)),
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.smap_vars.contains(r) => {
                let sym = match m {
                    "set" => "axiom_smap_set",
                    "get" => "axiom_smap_get",
                    "has" => "axiom_smap_has",
                    "len" => "axiom_smap_len",
                    _ => {
                        return Err(format!(
                            "unknown Map<str,u64> method `{}.{}` in x86_64 --jit",
                            r, m
                        ))
                    }
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.chan_vars.contains(r) => {
                let sym = match m {
                    "send" => "axiom_chan_send",
                    "recv" => "axiom_chan_recv",
                    "len" => "axiom_chan_len",
                    _ => {
                        return Err(format!(
                            "unknown Channel method `{}.{}` in x86_64 --jit",
                            r, m
                        ))
                    }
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
                        _ => {
                            return Err(format!(
                                "unknown Tensor method `{}.{}` in x86_64 --jit",
                                r, m
                            ))
                        }
                    };
                    self.emit_jit_c_handle_method(sym, r, args)
                }
            },
            _ => Err(format!(
                "`x86_64` JIT does not support method `{}.{}` — use default `axiom build`",
                receiver, method
            )),
        }
    }

    fn finalize(&mut self) -> Result<(), String> {
        if self.needs_print_u64 {
            self.emit_print_int_helper("__axiom_x64_print_u64", false);
        }
        if self.needs_print_i64 {
            self.emit_print_int_helper("__axiom_x64_print_i64", true);
        }

        // Deduplicated read-only string pool at end of code buffer, patched via PC-relative LEA RSI!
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

        // Patch all CALL rel32 sites
        let calls = std::mem::take(&mut self.call_patches);
        for (rel_pos, callee) in calls {
            let &tgt = self
                .fn_offsets
                .get(&callee)
                .ok_or_else(|| format!("unresolved x86_64 fn `{}`", callee))?;
            self.patch_rel32(rel_pos, tgt);
        }
        Ok(())
    }

    fn package_elf64(&mut self) -> Result<Vec<u8>, String> {
        self.finalize()?;
        let base_vaddr: u64 = 0x40_0000;
        let ehdr_sz: u64 = 64;
        let phdr_sz: u64 = 56;
        let code_off: u64 = ehdr_sz + phdr_sz; // 120 = 0x78
        let entry_vaddr: u64 = base_vaddr + code_off;
        let total_sz: u64 = code_off + self.code.len() as u64;

        let mut elf = Vec::with_capacity(total_sz as usize);
        // 1. Elf64_Ehdr (64 bytes)
        elf.extend_from_slice(b"\x7fELF");
        elf.extend_from_slice(&[2, 1, 1, 0]); // 64-bit, little-endian, EV_CURRENT, SysV ABI
        elf.extend_from_slice(&[0u8; 8]); // padding
        elf.extend_from_slice(&2u16.to_le_bytes()); // e_type = ET_EXEC
        elf.extend_from_slice(&62u16.to_le_bytes()); // e_machine = EM_X86_64
        elf.extend_from_slice(&1u32.to_le_bytes()); // e_version = 1
        elf.extend_from_slice(&entry_vaddr.to_le_bytes()); // e_entry
        elf.extend_from_slice(&ehdr_sz.to_le_bytes()); // e_phoff = 64
        elf.extend_from_slice(&0u64.to_le_bytes()); // e_shoff = 0
        elf.extend_from_slice(&0u32.to_le_bytes()); // e_flags
        elf.extend_from_slice(&(ehdr_sz as u16).to_le_bytes()); // e_ehsize = 64
        elf.extend_from_slice(&(phdr_sz as u16).to_le_bytes()); // e_phentsize = 56
        elf.extend_from_slice(&1u16.to_le_bytes()); // e_phnum = 1
        elf.extend_from_slice(&0u16.to_le_bytes()); // e_shentsize
        elf.extend_from_slice(&0u16.to_le_bytes()); // e_shnum
        elf.extend_from_slice(&0u16.to_le_bytes()); // e_shstrndx

        // 2. Elf64_Phdr (56 bytes): single PT_LOAD RX segment mapping header + code + rodata
        elf.extend_from_slice(&1u32.to_le_bytes()); // p_type = PT_LOAD
        elf.extend_from_slice(&5u32.to_le_bytes()); // p_flags = PF_R | PF_X
        elf.extend_from_slice(&0u64.to_le_bytes()); // p_offset = 0
        elf.extend_from_slice(&base_vaddr.to_le_bytes()); // p_vaddr
        elf.extend_from_slice(&base_vaddr.to_le_bytes()); // p_paddr
        elf.extend_from_slice(&total_sz.to_le_bytes()); // p_filesz
        elf.extend_from_slice(&total_sz.to_le_bytes()); // p_memsz
        elf.extend_from_slice(&0x1000u64.to_le_bytes()); // p_align = 4096

        // 3. Machine code + PC-relative string pool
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
    let opt_stats = optimize_module(&mut m);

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
    for item in &m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() {
                continue;
            }
            emitter.emit_function(f)?;
        }
    }

    let elf = emitter.package_elf64()?;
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
    })
}

/// Compile an Axiom module into raw System V AMD64 machine bytes ready for zero-disk `mmap` JIT.
pub fn compile_to_x86_64_jit_bytes(module: &Module) -> Result<X86JitCompiled, String> {
    let t0 = Instant::now();
    let mut m = module.clone();
    let _mono = specialize_module(&mut m);
    let opt_stats = optimize_module(&mut m);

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
    for item in &m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() {
                continue;
            }
            emitter.emit_function(f)?;
        }
    }
    emitter.finalize()?;

    Ok(X86JitCompiled {
        bytes: emitter.code,
        pinned_strings: emitter.pinned_strings,
        main_kind_tag,
        compile_us: t0.elapsed().as_micros(),
        opt_stats,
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
        memo_fn_count: 0,
        inlined_calls: 0,
        fn_cache_hits: 0,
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
        Err("native zero-disk JIT supports Apple Silicon macOS (ARM64) and Linux x86_64".into())
    }
}
