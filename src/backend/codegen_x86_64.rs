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
    pub simd_loops_vectorized: usize,
    pub regalloc_reused_regs: usize,
    pub stack_spills_avoided: usize,
    pub ssa_direct_fns: usize,
    pub ssa_loops_unrolled: usize,
    pub ssa_spills_used: usize,
    pub ssa_f64_ops: usize,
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

type X86StructSlotBinding = (String, Vec<(String, usize, ValKind)>);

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

fn count_slots_expr(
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
            count_slots_expr(cond, struct_defs, payload_enums)
                + count_slots_block(then_blk, struct_defs, payload_enums)
                + count_slots_block(else_blk, struct_defs, payload_enums)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            2 + count_slots_expr(scrutinee, struct_defs, payload_enums)
                + arms
                    .iter()
                    .map(|a| {
                        let b = match &a.pattern {
                            Pattern::Variant { bind: Some(_), .. } => 1,
                            Pattern::Bind(_) => 2,
                            _ => 0,
                        };
                        let g = a
                            .guard
                            .as_ref()
                            .map_or(0, |ge| count_slots_expr(ge, struct_defs, payload_enums));
                        b + g + count_slots_expr(&a.body, struct_defs, payload_enums)
                    })
                    .sum::<usize>()
        }
        Expr::StructLit { fields, .. } => fields
            .iter()
            .map(|(_, v)| count_slots_expr(v, struct_defs, payload_enums))
            .sum(),
        Expr::VariantLit { fields, .. } => fields
            .iter()
            .map(|(_, v)| count_slots_expr(v, struct_defs, payload_enums))
            .sum(),
        Expr::FieldAccess { expr: base, .. } => count_slots_expr(base, struct_defs, payload_enums),
        Expr::FormatStr { parts, .. } => parts
            .iter()
            .map(|p| match p {
                FormatPart::Lit(_) => 0,
                FormatPart::Expr(ex) => count_slots_expr(ex, struct_defs, payload_enums),
            })
            .sum(),
        Expr::Binary { lhs, rhs, .. } => {
            count_slots_expr(lhs, struct_defs, payload_enums)
                + count_slots_expr(rhs, struct_defs, payload_enums)
        }
        Expr::Unary { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => count_slots_expr(expr, struct_defs, payload_enums),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => args
            .iter()
            .map(|a| count_slots_expr(&a.expr, struct_defs, payload_enums))
            .sum(),
        _ => 0,
    }
}

fn slot_width_for_type(
    ty: &TypeExpr,
    struct_defs: &BTreeMap<String, Vec<(String, ValKind)>>,
    payload_enums: &BTreeSet<String>,
) -> usize {
    if let TypeExpr::Named(n) = ty {
        if let Some(fields) = struct_defs.get(n) {
            return fields.len().max(1);
        }
        if payload_enums.contains(n) {
            return 2;
        }
    }
    1
}

fn count_slots_block(
    blk: &Block,
    struct_defs: &BTreeMap<String, Vec<(String, ValKind)>>,
    payload_enums: &BTreeSet<String>,
) -> usize {
    let mut n = 0usize;
    for s in &blk.stmts {
        match s {
            Stmt::Let { ty, value, .. } => {
                let w = if let Some(t) = ty {
                    slot_width_for_type(t, struct_defs, payload_enums)
                } else {
                    match value {
                        Expr::StructLit { name, .. } => {
                            struct_defs.get(name).map_or(1, |f| f.len().max(1))
                        }
                        Expr::VariantLit { typestate, .. } if payload_enums.contains(typestate) => {
                            2
                        }
                        _ => 4, // conservative upper bound for struct-returning calls
                    }
                };
                n += w + count_slots_expr(value, struct_defs, payload_enums);
            }
            Stmt::Assign { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                n += count_slots_expr(value, struct_defs, payload_enums);
            }
            Stmt::Return { value: Some(v), .. } => {
                n += count_slots_expr(v, struct_defs, payload_enums);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                n += count_slots_expr(cond, struct_defs, payload_enums)
                    + count_slots_block(then_blk, struct_defs, payload_enums)
                    + else_blk
                        .as_ref()
                        .map_or(0, |eb| count_slots_block(eb, struct_defs, payload_enums));
            }
            Stmt::While { cond, body, .. } => {
                n += count_slots_expr(cond, struct_defs, payload_enums)
                    + count_slots_block(body, struct_defs, payload_enums);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                n += 3
                    + count_slots_expr(start, struct_defs, payload_enums)
                    + count_slots_expr(end, struct_defs, payload_enums)
                    + count_slots_block(body, struct_defs, payload_enums);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                n += count_slots_block(body, struct_defs, payload_enums);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        n += count_slots_expr(t, struct_defs, payload_enums);
    }
    n
}

struct X86Emitter {
    code: Vec<u8>,
    fn_offsets: HashMap<String, usize>,
    fn_ret_kind: BTreeMap<String, ValKind>,
    fn_ret_type: BTreeMap<String, TypeExpr>,
    fn_param_counts: HashMap<String, usize>,
    struct_defs: BTreeMap<String, Vec<(String, ValKind)>>,
    variant_tags: BTreeMap<(String, String), i64>,
    variant_payload_field: BTreeMap<(String, String), Option<(String, ValKind)>>,
    payload_enums: BTreeSet<String>,
    call_patches: Vec<(usize, String)>, // offset of rel32 inside E8 rel32
    fn_addr_patches: Vec<(usize, String)>, // offset of rel32 inside 48 8D 05 rel32 (LEA RAX)
    str_patches: Vec<(usize, Vec<u8>)>, // offset of rel32 inside 48 8D 35 rel32 (LEA RSI)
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
    cur_fn_regalloc: HashMap<String, usize>,

    // Per-function state
    cur_fn_name: String,
    cur_fn_body_start: usize,
    cur_fn_default_kind: ValKind,
    cur_fn_ret_struct: Option<String>,
    cur_fn_ret_payload_enum: Option<String>,
    cur_fn_has_aggregate_param: bool,
    cur_fn_memo_ptr: Option<u64>,
    scopes: Vec<HashMap<String, (usize, ValKind)>>,
    struct_scopes: Vec<HashMap<String, X86StructSlotBinding>>,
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

impl X86Emitter {
    fn new(m: &Module) -> Result<Self, String> {
        let mut fn_ret_kind = BTreeMap::new();
        let mut fn_ret_type = BTreeMap::new();
        let mut fn_param_counts = HashMap::new();
        let mut struct_defs = BTreeMap::new();
        let mut variant_tags = BTreeMap::new();
        let mut variant_payload_field = BTreeMap::new();
        let mut payload_enums = BTreeSet::new();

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
                    let mut has_payload = false;
                    for (idx, v) in ts.variants.iter().enumerate() {
                        if v.fields.len() > 1 {
                            return Err(format!(
                                "`x86_64-fast` supports up to 1 payload field per enum variant (`{}::{}` has {}) — use `axiom build`",
                                ts.name,
                                v.name,
                                v.fields.len()
                            ));
                        }
                        variant_tags.insert((ts.name.clone(), v.name.clone()), idx as i64);
                        if let Some(f) = v.fields.first() {
                            has_payload = true;
                            variant_payload_field.insert(
                                (ts.name.clone(), v.name.clone()),
                                Some((f.name.clone(), ValKind::from_type(&f.ty))),
                            );
                        } else {
                            variant_payload_field.insert((ts.name.clone(), v.name.clone()), None);
                        }
                    }
                    if has_payload {
                        payload_enums.insert(ts.name.clone());
                    }
                }
                Item::Fn(f) => {
                    if !f.type_params.is_empty() {
                        continue;
                    }
                    fn_ret_kind.insert(f.name.clone(), ValKind::from_type(&f.ret_ty));
                    fn_ret_type.insert(f.name.clone(), f.ret_ty.clone());
                    fn_param_counts.insert(f.name.clone(), f.params.len());
                }
                _ => {}
            }
        }

        Ok(Self {
            code: Vec::with_capacity(2048),
            fn_offsets: HashMap::new(),
            fn_ret_kind,
            fn_ret_type,
            fn_param_counts,
            struct_defs,
            variant_tags,
            variant_payload_field,
            payload_enums,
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
            cur_fn_regalloc: HashMap::new(),
            cur_fn_name: String::new(),
            cur_fn_body_start: 0,
            cur_fn_default_kind: ValKind::Unsigned,
            cur_fn_ret_struct: None,
            cur_fn_ret_payload_enum: None,
            cur_fn_has_aggregate_param: false,
            cur_fn_memo_ptr: None,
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

    fn emit_mov_rax_from_retreg(&mut self, reg: usize) {
        match reg {
            0 => {}
            1 => self.emit(&[0x48, 0x89, 0xd0]), // MOV RAX, RDX
            2 => self.emit(&[0x48, 0x89, 0xc8]), // MOV RAX, RCX
            3 => self.emit(&[0x4c, 0x89, 0xc0]), // MOV RAX, R8
            _ => unreachable!(),
        }
    }

    fn emit_pop_aligned_retreg(&mut self, reg: usize) {
        match reg {
            0 => self.emit(&[0x58, 0x48, 0x83, 0xc4, 0x08]), // POP RAX; ADD RSP, 8
            1 => self.emit(&[0x5a, 0x48, 0x83, 0xc4, 0x08]), // POP RDX; ADD RSP, 8
            2 => self.emit(&[0x59, 0x48, 0x83, 0xc4, 0x08]), // POP RCX; ADD RSP, 8
            3 => self.emit(&[0x41, 0x58, 0x48, 0x83, 0xc4, 0x08]), // POP R8; ADD RSP, 8
            _ => unreachable!(),
        }
    }

    fn emit_return_epilogue(&mut self) -> Result<(), String> {
        // Exit any active lexical arenas before returning (preserving RAX/RDX/RCX/R8!)
        if self.jit_mode && self.arena_depth > 0 {
            let ret_words = if let Some(ref sname) = self.cur_fn_ret_struct {
                self.struct_defs.get(sname).map_or(1, |f| f.len().max(1))
            } else if self.cur_fn_ret_payload_enum.is_some() {
                2
            } else {
                1
            };
            for r in 0..ret_words {
                match r {
                    0 => self.emit_push_aligned_rax(),
                    1 => self.emit(&[0x48, 0x83, 0xec, 0x08, 0x52]), // SUB RSP, 8; PUSH RDX
                    2 => self.emit(&[0x48, 0x83, 0xec, 0x08, 0x51]), // SUB RSP, 8; PUSH RCX
                    3 => self.emit(&[0x48, 0x83, 0xec, 0x08, 0x41, 0x50]), // SUB RSP, 8; PUSH R8
                    _ => unreachable!(),
                }
            }
            for _ in 0..self.arena_depth {
                self.emit_jit_c_call("axiom_arena_exit", &[])?;
            }
            for r in (0..ret_words).rev() {
                self.emit_pop_aligned_retreg(r);
            }
        }
        if let Some(table_ptr) = self.cur_fn_memo_ptr {
            // Store [valid=1, key=RBX, val=RAX] into direct-mapped 2048-slot L1 cache!
            self.emit(&[0x48, 0x89, 0xc1]); // MOV RCX, RAX
            self.emit(&[0x48, 0x89, 0xd8]); // MOV RAX, RBX
            self.emit(&[0x48, 0x25, 0xff, 0x07, 0x00, 0x00]); // AND RAX, 0x7ff
            self.emit(&[0x48, 0x8d, 0x04, 0x40]); // LEA RAX, [RAX + RAX*2]
            self.emit(&[0x48, 0xc1, 0xe0, 0x03]); // SHL RAX, 3
            self.emit(&[0x49, 0xba]); // MOV R10, imm64
            self.emit_u64(table_ptr);
            self.emit(&[0x49, 0x01, 0xc2]); // ADD R10, RAX
            self.emit(&[0x49, 0xc7, 0x02, 0x01, 0x00, 0x00, 0x00]); // MOV QWORD [R10], 1
            self.emit(&[0x49, 0x89, 0x5a, 0x08]); // MOV [R10 + 8], RBX
            self.emit(&[0x49, 0x89, 0x4a, 0x10]); // MOV [R10 + 16], RCX
            self.emit(&[0x48, 0x89, 0xc8]); // MOV RAX, RCX
        }
        self.emit_epilogue();
        Ok(())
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

    fn lookup_struct_var(&self, name: &str) -> Option<X86StructSlotBinding> {
        for sc in self.struct_scopes.iter().rev() {
            if let Some(info) = sc.get(name) {
                return Some(info.clone());
            }
        }
        None
    }

    fn lookup_enum_var(&self, name: &str) -> Option<(String, usize, usize)> {
        for sc in self.enum_scopes.iter().rev() {
            if let Some(info) = sc.get(name) {
                return Some(info.clone());
            }
        }
        None
    }

    fn infer_expr_struct(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::StructLit { name, .. } if self.struct_defs.contains_key(name) => {
                Some(name.clone())
            }
            Expr::Var(n, _) => self.lookup_struct_var(n).map(|(s, _)| s),
            Expr::Call { callee, .. } => match self.fn_ret_type.get(callee) {
                Some(TypeExpr::Named(n)) if self.struct_defs.contains_key(n) => Some(n.clone()),
                _ => None,
            },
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
            Expr::Var(n, _) => self.lookup_enum_var(n).map(|(en, _, _)| en),
            Expr::Call { callee, .. } => match self.fn_ret_type.get(callee) {
                Some(TypeExpr::Named(n)) if self.payload_enums.contains(n) => Some(n.clone()),
                _ => None,
            },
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

    fn emit_struct_expr_into_retregs(&mut self, e: &Expr) -> Result<String, String> {
        match e {
            Expr::StructLit { name, fields, .. } => {
                let def = self
                    .struct_defs
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("unknown struct `{}` in x86_64 backend", name))?;
                for (fname, _) in &def {
                    let fexpr = fields
                        .iter()
                        .find(|(k, _)| k == fname)
                        .map(|(_, v)| v)
                        .ok_or_else(|| format!("missing field `{}.{}`", name, fname))?;
                    self.emit_expr(fexpr)?;
                    self.emit_push_aligned_rax();
                }
                for ri in (0..def.len()).rev() {
                    self.emit_pop_aligned_retreg(ri);
                }
                Ok(name.clone())
            }
            Expr::Var(n, _) => {
                let (sname, slots) = self
                    .lookup_struct_var(n)
                    .ok_or_else(|| format!("undefined struct var `{}`", n))?;
                for (_, slot, _) in &slots {
                    self.emit_load_slot(*slot);
                    self.emit_push_aligned_rax();
                }
                for ri in (0..slots.len()).rev() {
                    self.emit_pop_aligned_retreg(ri);
                }
                Ok(sname)
            }
            Expr::Call { callee, args, .. } => {
                let sname = self
                    .infer_expr_struct(e)
                    .ok_or_else(|| format!("call `{}` does not return struct", callee))?;
                self.emit_call_expr(callee, args)?;
                Ok(sname)
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let sname = self
                    .infer_expr_struct(e)
                    .ok_or_else(|| "if-expr does not return struct".to_string())?;
                self.emit_expr(cond)?;
                let j_else = self.emit_je_zero_placeholder();
                self.emit_block_stmts_only(then_blk)?;
                if let Some(t) = &then_blk.tail {
                    self.emit_struct_expr_into_retregs(t)?;
                }
                let j_end = self.emit_jmp_placeholder();
                let else_pos = self.code.len();
                self.patch_rel32(j_else, else_pos);
                self.emit_block_stmts_only(else_blk)?;
                if let Some(t) = &else_blk.tail {
                    self.emit_struct_expr_into_retregs(t)?;
                }
                let end_pos = self.code.len();
                self.patch_rel32(j_end, end_pos);
                Ok(sname)
            }
            _ => Err("unsupported struct expression in x86_64 backend".into()),
        }
    }

    fn emit_enum_expr_into_retregs(&mut self, e: &Expr) -> Result<String, String> {
        match e {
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
                self.emit_imm64_rax(tag as u64);
                self.emit_push_aligned_rax();
                if let Some((_, val_expr)) = fields.first() {
                    self.emit_expr(val_expr)?;
                } else {
                    self.emit_imm64_rax(0);
                }
                self.emit(&[0x48, 0x89, 0xc2]); // MOV RDX, RAX (payload -> RDX)
                self.emit_pop_aligned_retreg(0); // POP RAX (tag -> RAX)
                Ok(typestate.clone())
            }
            Expr::Var(n, _) => {
                let (ename, tslot, pslot) = self
                    .lookup_enum_var(n)
                    .ok_or_else(|| format!("undefined payload enum var `{}`", n))?;
                self.emit_load_slot(pslot);
                self.emit(&[0x48, 0x89, 0xc2]); // MOV RDX, RAX
                self.emit_load_slot(tslot); // RAX = tag
                Ok(ename)
            }
            Expr::Call { callee, args, .. } => {
                let ename = self
                    .infer_expr_payload_enum(e)
                    .ok_or_else(|| format!("call `{}` does not return payload enum", callee))?;
                self.emit_call_expr(callee, args)?;
                Ok(ename)
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                let ename = self
                    .infer_expr_payload_enum(e)
                    .ok_or_else(|| "if-expr does not return payload enum".to_string())?;
                self.emit_expr(cond)?;
                let j_else = self.emit_je_zero_placeholder();
                self.emit_block_stmts_only(then_blk)?;
                if let Some(t) = &then_blk.tail {
                    self.emit_enum_expr_into_retregs(t)?;
                }
                let j_end = self.emit_jmp_placeholder();
                let else_pos = self.code.len();
                self.patch_rel32(j_else, else_pos);
                self.emit_block_stmts_only(else_blk)?;
                if let Some(t) = &else_blk.tail {
                    self.emit_enum_expr_into_retregs(t)?;
                }
                let end_pos = self.code.len();
                self.patch_rel32(j_end, end_pos);
                Ok(ename)
            }
            _ => Err("unsupported payload enum expression in x86_64 backend".into()),
        }
    }

    fn emit_block_stmts_only(&mut self, blk: &Block) -> Result<(), String> {
        let copy = Block {
            stmts: blk.stmts.clone(),
            tail: None,
            span: blk.span,
        };
        self.emit_block_stmts(&copy)
    }

    fn emit_call_expr(&mut self, callee: &str, args: &[CallArg]) -> Result<(), String> {
        let Some(&arity) = self.fn_param_counts.get(callee) else {
            return Err(format!(
                "`x86_64-fast` backend cannot call unknown fn `{}`",
                callee
            ));
        };
        if arity != args.len() {
            return Err(format!(
                "`x86_64-fast` backend argument mismatch calling `{}`",
                callee
            ));
        }
        // Flatten struct & payload-enum args into consecutive System V ABI registers (up to 6).
        let mut flat_count = 0usize;
        for a in args {
            if let Some(sname) = self.infer_expr_struct(&a.expr) {
                let nfields = self.struct_defs.get(&sname).map_or(0, |f| f.len());
                self.emit_struct_expr_into_retregs(&a.expr)?;
                for fi in 0..nfields {
                    self.emit_mov_rax_from_retreg(fi);
                    self.emit_push_aligned_rax();
                    flat_count += 1;
                }
            } else if self.infer_expr_payload_enum(&a.expr).is_some() {
                self.emit_enum_expr_into_retregs(&a.expr)?;
                self.emit_push_aligned_rax(); // tag
                self.emit(&[0x48, 0x89, 0xd0]); // MOV RAX, RDX
                self.emit_push_aligned_rax(); // payload
                flat_count += 2;
            } else {
                self.emit_expr(&a.expr)?;
                self.emit_push_aligned_rax();
                flat_count += 1;
            }
        }
        if flat_count > 6 {
            return Err(format!(
                "`x86_64-fast` backend supports up to 6 flattened register args (`{}` has {})",
                callee, flat_count
            ));
        }
        for ri in (0..flat_count).rev() {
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
        self.call_patches.push((p, callee.to_string()));
        Ok(())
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
            Expr::FieldAccess {
                expr: base, field, ..
            } => {
                if let Expr::Var(vname, _) = base.as_ref() {
                    if let Some((_, slots)) = self.lookup_struct_var(vname) {
                        if let Some((_, _, k)) = slots.iter().find(|(fnm, _, _)| fnm == field) {
                            return *k;
                        }
                    }
                }
                self.cur_fn_default_kind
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
            Expr::FormatStr { parts, .. } if self.jit_mode => {
                let empty = std::ffi::CString::new("").unwrap_or_default();
                let empty_ptr = empty.as_ptr() as usize as u64;
                self.pinned_strings.push(empty);
                self.emit_imm64_rax(empty_ptr);
                self.emit_push_aligned_rax(); // acc on stack
                let concat_addr =
                    crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_str_concat")
                        .map(|(a, _)| a)
                        .ok_or_else(|| "missing axiom_str_concat in x86_64 JIT".to_string())?;
                for part in parts {
                    match part {
                        FormatPart::Lit(s) => {
                            if s.is_empty() {
                                continue;
                            }
                            let cs = std::ffi::CString::new(s.as_str()).unwrap_or_default();
                            let ptr = cs.as_ptr() as usize as u64;
                            self.pinned_strings.push(cs);
                            self.emit_imm64_rax(ptr);
                        }
                        FormatPart::Expr(ex) => {
                            if self.is_str_expr(ex) {
                                self.emit_expr(ex)?;
                            } else {
                                match self.expr_kind(ex) {
                                    ValKind::Float => {
                                        self.emit_jit_c_call_f64_last("axiom_f64_to_str", &[], ex)?;
                                    }
                                    ValKind::Signed => {
                                        self.emit_jit_c_call("axiom_i64_to_str", &[ex])?;
                                    }
                                    ValKind::Bool => {
                                        self.emit_jit_c_call("axiom_bool_to_str", &[ex])?;
                                    }
                                    ValKind::Unsigned => {
                                        self.emit_jit_c_call("axiom_u64_to_str", &[ex])?;
                                    }
                                }
                            }
                        }
                    }
                    // RDI = acc (popped), RSI = part (RAX), call axiom_str_concat
                    self.emit(&[0x5f, 0x48, 0x83, 0xc4, 0x08]); // POP RDI; ADD RSP, 8
                    self.emit(&[0x48, 0x89, 0xc6]); // MOV RSI, RAX
                    self.emit(&[0x49, 0xbb]); // MOV R11, concat_addr
                    self.emit_u64(concat_addr);
                    self.emit(&[0x41, 0xff, 0xd3]); // CALL R11
                    self.emit_push_aligned_rax(); // push updated acc
                }
                self.emit(&[0x58, 0x48, 0x83, 0xc4, 0x08]); // POP RAX; ADD RSP, 8
                Ok(())
            }
            Expr::FieldAccess {
                expr: base, field, ..
            } => {
                if let Expr::Var(vname, _) = base.as_ref() {
                    if let Some((_, slots)) = self.lookup_struct_var(vname) {
                        if let Some((_, slot, _)) = slots.iter().find(|(fnm, _, _)| fnm == field) {
                            self.emit_load_slot(*slot);
                            return Ok(());
                        }
                    }
                }
                Err(format!(
                    "`x86_64-fast` cannot resolve field access `.{}`",
                    field
                ))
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
                if self.payload_enums.contains(typestate) {
                    self.emit_enum_expr_into_retregs(expr)?;
                    return Ok(());
                }
                if !fields.is_empty() {
                    return Err(format!(
                        "`x86_64-fast` does not support multi-field variant `{}::{}`",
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
                    BinOp::Add | BinOp::WrapAdd => self.emit(&[0x48, 0x01, 0xc8]), // ADD RAX, RCX
                    BinOp::Sub | BinOp::WrapSub => self.emit(&[0x48, 0x29, 0xc1, 0x48, 0x89, 0xc8]), // SUB RCX, RAX; MOV RAX, RCX
                    BinOp::Mul | BinOp::WrapMul => self.emit(&[0x48, 0x0f, 0xaf, 0xc1]), // IMUL RAX, RCX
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
            Expr::Call { callee, args, .. } => self.emit_call_expr(callee, args),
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
                if let Some(ename) = self.infer_expr_payload_enum(scrutinee) {
                    let tslot = self.alloc_slot(None, ValKind::Signed);
                    let pslot = self.alloc_slot(None, ValKind::Unsigned);
                    self.emit_enum_expr_into_retregs(scrutinee)?;
                    self.emit_store_slot(tslot); // RAX = tag
                    self.emit(&[0x48, 0x89, 0xd0]); // MOV RAX, RDX (payload)
                    self.emit_store_slot(pslot);
                    let mut end_jmps = Vec::new();
                    for arm in arms {
                        match &arm.pattern {
                            Pattern::Wildcard => {
                                if let Some(guard) = &arm.guard {
                                    self.emit_expr(guard)?;
                                    let j_next = self.emit_je_zero_placeholder();
                                    self.emit_expr(&arm.body)?;
                                    end_jmps.push(self.emit_jmp_placeholder());
                                    let next_pos = self.code.len();
                                    self.patch_rel32(j_next, next_pos);
                                } else {
                                    self.emit_expr(&arm.body)?;
                                    end_jmps.push(self.emit_jmp_placeholder());
                                    break;
                                }
                            }
                            Pattern::Bind(bname) => {
                                self.scopes.push(HashMap::new());
                                self.enum_scopes.push(HashMap::new());
                                if let Some(etop) = self.enum_scopes.last_mut() {
                                    etop.insert(bname.clone(), (ename.clone(), tslot, pslot));
                                }
                                let j_guard = if let Some(guard) = &arm.guard {
                                    self.emit_expr(guard)?;
                                    Some(self.emit_je_zero_placeholder())
                                } else {
                                    None
                                };
                                self.emit_expr(&arm.body)?;
                                self.enum_scopes.pop();
                                self.scopes.pop();
                                end_jmps.push(self.emit_jmp_placeholder());
                                if let Some(jg) = j_guard {
                                    let next_pos = self.code.len();
                                    self.patch_rel32(jg, next_pos);
                                } else {
                                    break;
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
                                        format!("unknown variant `{}::{}`", typestate, variant)
                                    })?;
                                let payload_field = self
                                    .variant_payload_field
                                    .get(&(typestate.clone(), variant.clone()))
                                    .cloned()
                                    .flatten();
                                self.emit_load_slot(tslot);
                                self.emit_push_aligned_rax();
                                self.emit_imm64_rax(tag as u64);
                                self.emit_pop_aligned_rcx();
                                self.emit(&[0x48, 0x39, 0xc1, 0x0f, 0x85]); // CMP RCX, RAX; JNE next
                                let j_next = self.code.len();
                                self.emit_i32(0);
                                self.scopes.push(HashMap::new());
                                self.struct_scopes.push(HashMap::new());
                                if let Some(bname) = bind {
                                    if let Some((fname, payload_kind)) = payload_field {
                                        let bslot = self.alloc_slot(Some(bname), payload_kind);
                                        self.emit_load_slot(pslot);
                                        self.emit_store_slot(bslot);
                                        if let Some(stop) = self.struct_scopes.last_mut() {
                                            stop.insert(
                                                bname.clone(),
                                                (
                                                    format!("{}::{}", typestate, variant),
                                                    vec![(fname, bslot, payload_kind)],
                                                ),
                                            );
                                        }
                                    } else {
                                        let bslot = self.alloc_slot(Some(bname), ValKind::Unsigned);
                                        self.emit_load_slot(pslot);
                                        self.emit_store_slot(bslot);
                                    }
                                }
                                let j_guard = if let Some(guard) = &arm.guard {
                                    self.emit_expr(guard)?;
                                    Some(self.emit_je_zero_placeholder())
                                } else {
                                    None
                                };
                                self.emit_expr(&arm.body)?;
                                self.struct_scopes.pop();
                                self.scopes.pop();
                                end_jmps.push(self.emit_jmp_placeholder());
                                let next_pos = self.code.len();
                                self.patch_rel32(j_next, next_pos);
                                if let Some(jg) = j_guard {
                                    self.patch_rel32(jg, next_pos);
                                }
                            }
                            _ => {}
                        }
                    }
                    let end_pos = self.code.len();
                    for j in end_jmps {
                        self.patch_rel32(j, end_pos);
                    }
                    return Ok(());
                }

                let sk = self.expr_kind(scrutinee);
                let sslot = self.alloc_slot(None, sk);
                self.emit_expr(scrutinee)?;
                self.emit_store_slot(sslot);
                let mut end_jmps = Vec::new();
                for arm in arms {
                    match &arm.pattern {
                        Pattern::Wildcard => {
                            if let Some(guard) = &arm.guard {
                                self.emit_expr(guard)?;
                                let j_next = self.emit_je_zero_placeholder();
                                self.emit_expr(&arm.body)?;
                                end_jmps.push(self.emit_jmp_placeholder());
                                let next_pos = self.code.len();
                                self.patch_rel32(j_next, next_pos);
                            } else {
                                self.emit_expr(&arm.body)?;
                                end_jmps.push(self.emit_jmp_placeholder());
                                break;
                            }
                        }
                        Pattern::Bind(bname) => {
                            self.scopes.push(HashMap::new());
                            let bslot = self.alloc_slot(Some(bname), sk);
                            self.emit_load_slot(sslot);
                            self.emit_store_slot(bslot);
                            let j_guard = if let Some(guard) = &arm.guard {
                                self.emit_expr(guard)?;
                                Some(self.emit_je_zero_placeholder())
                            } else {
                                None
                            };
                            self.emit_expr(&arm.body)?;
                            self.scopes.pop();
                            end_jmps.push(self.emit_jmp_placeholder());
                            if let Some(jg) = j_guard {
                                let next_pos = self.code.len();
                                self.patch_rel32(jg, next_pos);
                            } else {
                                break;
                            }
                        }
                        Pattern::Int(v) => {
                            self.emit_load_slot(sslot);
                            self.emit_push_aligned_rax();
                            self.emit_imm64_rax(*v as u64);
                            self.emit_pop_aligned_rcx();
                            self.emit(&[0x48, 0x39, 0xc1, 0x0f, 0x85]); // CMP RCX, RAX; JNE next
                            let j_next = self.code.len();
                            self.emit_i32(0);
                            let j_guard = if let Some(guard) = &arm.guard {
                                self.emit_expr(guard)?;
                                Some(self.emit_je_zero_placeholder())
                            } else {
                                None
                            };
                            self.emit_expr(&arm.body)?;
                            end_jmps.push(self.emit_jmp_placeholder());
                            let next_pos = self.code.len();
                            self.patch_rel32(j_next, next_pos);
                            if let Some(jg) = j_guard {
                                self.patch_rel32(jg, next_pos);
                            }
                        }
                        Pattern::Bool(b) => {
                            self.emit_load_slot(sslot);
                            self.emit(&[0x48, 0x83, 0xf8, u8::from(*b), 0x0f, 0x85]);
                            let j_next = self.code.len();
                            self.emit_i32(0);
                            let j_guard = if let Some(guard) = &arm.guard {
                                self.emit_expr(guard)?;
                                Some(self.emit_je_zero_placeholder())
                            } else {
                                None
                            };
                            self.emit_expr(&arm.body)?;
                            end_jmps.push(self.emit_jmp_placeholder());
                            let next_pos = self.code.len();
                            self.patch_rel32(j_next, next_pos);
                            if let Some(jg) = j_guard {
                                self.patch_rel32(jg, next_pos);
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
                            let j_guard = if let Some(guard) = &arm.guard {
                                self.emit_expr(guard)?;
                                Some(self.emit_je_zero_placeholder())
                            } else {
                                None
                            };
                            self.emit_expr(&arm.body)?;
                            self.scopes.pop();
                            end_jmps.push(self.emit_jmp_placeholder());
                            let next_pos = self.code.len();
                            self.patch_rel32(j_next, next_pos);
                            if let Some(jg) = j_guard {
                                self.patch_rel32(jg, next_pos);
                            }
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
        if self.cur_fn_memo_ptr.is_some()
            || self.cur_fn_has_aggregate_param
            || self.cur_fn_ret_struct.is_some()
            || self.cur_fn_ret_payload_enum.is_some()
            || self.arena_depth > 0
        {
            return Ok(false);
        }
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
        // Struct binding flattened into hardware slots!
        let struct_ty = match ty {
            Some(TypeExpr::Named(n)) if self.struct_defs.contains_key(n) => Some(n.clone()),
            _ => self.infer_expr_struct(value),
        };
        if let Some(sname) = struct_ty {
            let def = self
                .struct_defs
                .get(&sname)
                .cloned()
                .ok_or_else(|| format!("unknown struct `{}`", sname))?;
            self.emit_struct_expr_into_retregs(value)?;
            let mut bindings = Vec::with_capacity(def.len());
            for (fi, (fname, fk)) in def.iter().enumerate() {
                let fslot = self.alloc_slot(None, *fk);
                self.emit_mov_rax_from_retreg(fi);
                self.emit_store_slot(fslot);
                bindings.push((fname.clone(), fslot, *fk));
            }
            if let Some(stop) = self.struct_scopes.last_mut() {
                stop.insert(name.to_string(), (sname, bindings));
            }
            return Ok(());
        }
        // Payload enum binding flattened into (tag_slot, payload_slot)!
        let enum_ty = match ty {
            Some(TypeExpr::Named(n)) if self.payload_enums.contains(n) => Some(n.clone()),
            _ => self.infer_expr_payload_enum(value),
        };
        if let Some(ename) = enum_ty {
            let tslot = self.alloc_slot(None, ValKind::Signed);
            let pslot = self.alloc_slot(None, ValKind::Unsigned);
            self.emit_enum_expr_into_retregs(value)?;
            self.emit_store_slot(tslot); // RAX = tag
            self.emit(&[0x48, 0x89, 0xd0]); // MOV RAX, RDX (payload)
            self.emit_store_slot(pslot);
            if let Some(etop) = self.enum_scopes.last_mut() {
                etop.insert(name.to_string(), (ename, tslot, pslot));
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
        self.emit_store_slot(slot);
        Ok(())
    }

    fn emit_assign_slot(
        &mut self,
        slot: usize,
        kind: ValKind,
        op: &AssignOp,
        value: &Expr,
    ) -> Result<(), String> {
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
        Ok(())
    }

    fn emit_sse2_combine_rax_into_slot(&mut self, acc_slot: usize, rop: u8) {
        // rop: 0=Add, 1=Sub, 2=Xor, 3=FAdd, 4=FSub. RAX holds delta; preserves R9/R11!
        self.emit(&[0x48, 0x89, 0xc1]); // MOV RCX, RAX (delta)
        self.emit_load_slot(acc_slot); // RAX = old acc
        match rop {
            0 => self.emit(&[0x48, 0x01, 0xc8]), // ADD RAX, RCX
            1 => self.emit(&[0x48, 0x29, 0xc8]), // SUB RAX, RCX
            2 => self.emit(&[0x48, 0x31, 0xc8]), // XOR RAX, RCX
            3 => {
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc9]); // MOVQ XMM1, RCX
                self.emit(&[0xf2, 0x0f, 0x58, 0xc1]); // ADDSD XMM0, XMM1
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
            }
            _ => {
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc0]); // MOVQ XMM0, RAX
                self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xc9]); // MOVQ XMM1, RCX
                self.emit(&[0xf2, 0x0f, 0x5c, 0xc1]); // SUBSD XMM0, XMM1
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xc0]); // MOVQ RAX, XMM0
            }
        }
        self.emit_store_slot(acc_slot);
    }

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
                self.emit(&[0x66, 0x0f, 0xd4, 0xe5]); // PADDQ XMM4, XMM5
                self.emit(&[0x66, 0x0f, 0x6f, 0xd4]); // MOVDQA XMM2, XMM4
                self.emit(&[0x66, 0x0f, 0x73, 0xda, 0x08]); // PSRLDQ XMM2, 8
                self.emit(&[0x66, 0x0f, 0xd4, 0xe2]); // PADDQ XMM4, XMM2
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xe0]); // MOVQ RAX, XMM4
            }
            2 => {
                self.emit(&[0x66, 0x0f, 0xef, 0xe5]); // PXOR XMM4, XMM5
                self.emit(&[0x66, 0x0f, 0x6f, 0xd4]); // MOVDQA XMM2, XMM4
                self.emit(&[0x66, 0x0f, 0x73, 0xda, 0x08]); // PSRLDQ XMM2, 8
                self.emit(&[0x66, 0x0f, 0xef, 0xe2]); // PXOR XMM4, XMM2
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xe0]); // MOVQ RAX, XMM4
            }
            _ => {
                self.emit(&[0x66, 0x0f, 0x58, 0xe5]); // ADDPD XMM4, XMM5
                self.emit(&[0x66, 0x0f, 0x6f, 0xd4]); // MOVDQA XMM2, XMM4
                self.emit(&[0x66, 0x0f, 0x73, 0xda, 0x08]); // PSRLDQ XMM2, 8
                self.emit(&[0xf2, 0x0f, 0x58, 0xe2]); // ADDSD XMM4, XMM2
                self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xe0]); // MOVQ RAX, XMM4
            }
        }
    }

    fn emit_inc_slot_by_1(&mut self, slot: usize) {
        self.emit_load_slot(slot);
        self.emit(&[0x48, 0xff, 0xc0]); // INC RAX
        self.emit_store_slot(slot);
    }

    /// Zero-LLVM x86_64 Baseline SSE2 128-bit (`XMM4`/`XMM5`) Auto-Vectorization + 4x Unrolling:
    ///   - Case B (`--jit`): Direct 32-byte/iter `MOVDQU XMM2, [R11]; MOVDQU XMM3, [R11+16]`
    ///     streaming over `Vec`/`Vec<f64>` on bounds-elided `v.get_unchecked(i)`.
    ///   - Case A (`x86_64-fast` & `--jit`): 4x unrolled parallel SSE2 reduction (`PADDQ`/`PXOR`/`ADDPD`).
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

        let (rop, rhs): (u8, &Expr) = match op {
            AssignOp::AddAssign => (if acc_kind.is_float() { 3 } else { 0 }, value),
            AssignOp::SubAssign => (if acc_kind.is_float() { 4 } else { 1 }, value),
            AssignOp::Assign => match value {
                Expr::Binary {
                    op: BinOp::Add,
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
        let jcc_ge: u8 = if signed { 0x8d } else { 0x83 }; // JGE / JAE

        // Case B: Direct `Vec` / `Vec<f64>` SSE2 streaming (`MOVDQU XMM2/XMM3`)!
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
                        self.scopes.push(HashMap::new());
                        let vslot = self.alloc_slot(Some(var), idx_kind);
                        let eslot = self.alloc_slot(None, idx_kind);
                        self.emit_expr(start)?;
                        self.emit_store_slot(vslot);
                        self.emit_expr(end)?;
                        self.emit_store_slot(eslot);

                        // RCX = start, RAX = end
                        self.emit_load_slot(vslot);
                        self.emit(&[0x48, 0x89, 0xc1]); // MOV RCX, RAX
                        self.emit_load_slot(eslot);
                        self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
                        self.emit(&[0x0f, jcc_ge]);
                        let j_done = self.code.len();
                        self.emit_i32(0);

                        // If checked `v.get(i)`, single pre-loop bounds check (`end <= v->len`)!
                        if method == "get" {
                            if let Some((oob_addr, _)) =
                                crate::backend::jit_rt::lookup_jit_runtime_symbol("axiom_vec_get")
                            {
                                self.emit(&[0x49, 0x89, 0xc0]); // MOV R8, RAX (save end)
                                self.emit_load_slot(v_slot); // RAX = AxVec*
                                self.emit(&[0x4c, 0x3b, 0x40, 0x08]); // CMP R8, [RAX + 8] (end vs len)
                                self.emit(&[0x0f, 0x86]); // JBE .in_bounds
                                let j_inb = self.code.len();
                                self.emit_i32(0);
                                self.emit(&[0x48, 0x89, 0xc7]); // MOV RDI, RAX (vec)
                                self.emit(&[0x4c, 0x89, 0xc6]); // MOV RSI, R8
                                self.emit(&[0x48, 0xff, 0xce]); // DEC RSI (end - 1)
                                self.emit(&[0x48, 0x83, 0xe4, 0xf0]); // AND RSP, -16
                                self.emit(&[0x48, 0xb8]); // MOV RAX, imm64
                                self.emit(&oob_addr.to_le_bytes());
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
                        self.emit_load_slot(v_slot);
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
                        self.emit_sse2_vec_accum_xmm4_xmm5(rop);
                        self.emit(&[0x49, 0xff, 0xca]); // DEC R10
                        self.emit(&[0x0f, 0x85]); // JNZ vec_top
                        let j_back = self.code.len();
                        self.emit_i32(0);
                        self.patch_rel32(j_back, vec_top);

                        let skip_vec = self.code.len();
                        self.patch_rel32(j_skip_vec, skip_vec);

                        self.emit_sse2_hreduce_xmm4_xmm5_to_rax(rop);
                        self.emit_sse2_combine_rax_into_slot(acc_slot, rop);

                        // Scalar remainder (0..3 elements)
                        self.emit(&[0x4d, 0x85, 0xc9]); // TEST R9, R9
                        self.emit(&[0x0f, 0x84]); // JZ done
                        let j_skip_rem = self.code.len();
                        self.emit_i32(0);

                        let rem_top = self.code.len();
                        self.emit(&[0x49, 0x8b, 0x03]); // MOV RAX, [R11]
                        self.emit(&[0x49, 0x83, 0xc3, 0x08]); // ADD R11, 8
                        self.emit_sse2_combine_rax_into_slot(acc_slot, rop);
                        self.emit(&[0x49, 0xff, 0xc9]); // DEC R9
                        self.emit(&[0x0f, 0x85]); // JNZ rem_top
                        let j_rback = self.code.len();
                        self.emit_i32(0);
                        self.patch_rel32(j_rback, rem_top);

                        let done = self.code.len();
                        self.patch_rel32(j_done, done);
                        self.patch_rel32(j_skip_rem, done);
                        self.scopes.pop();
                        self.simd_loops_vectorized += 1;
                        return Ok(true);
                    }
                }
            }
        }

        // Case A: Pure 4x-unrolled baseline SSE2 compute reduction loop!
        if !x86_expr_is_pure_simd_lane(rhs, acc_name)
            || !x86_expr_has_non_trivial_op(rhs)
            || self.expr_kind(rhs).is_float() != acc_kind.is_float()
        {
            return Ok(false);
        }

        self.scopes.push(HashMap::new());
        let vslot = self.alloc_slot(Some(var), idx_kind);
        let eslot = self.alloc_slot(None, idx_kind);
        let veslot = self.alloc_slot(None, idx_kind);
        self.emit_expr(start)?;
        self.emit_store_slot(vslot);
        self.emit_expr(end)?;
        self.emit_store_slot(eslot);

        // Guard: if start >= end -> done
        self.emit_load_slot(vslot);
        self.emit(&[0x48, 0x89, 0xc1]); // MOV RCX, RAX (start)
        self.emit_load_slot(eslot);
        self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
        self.emit(&[0x0f, jcc_ge]);
        let j_done = self.code.len();
        self.emit_i32(0);

        // vec_end = end - ((end - start) & 3)
        self.emit(&[0x48, 0x89, 0xc2]); // MOV RDX, RAX (end)
        self.emit(&[0x48, 0x29, 0xca]); // SUB RDX, RCX
        self.emit(&[0x48, 0x83, 0xe2, 0x03]); // AND RDX, 3
        self.emit(&[0x48, 0x29, 0xd0]); // SUB RAX, RDX
        self.emit_store_slot(veslot);

        self.emit(&[0x66, 0x0f, 0xef, 0xe4]); // PXOR XMM4, XMM4
        self.emit(&[0x66, 0x0f, 0xef, 0xed]); // PXOR XMM5, XMM5

        let vec_top = self.code.len();
        self.emit_load_slot(vslot);
        self.emit(&[0x48, 0x89, 0xc1]); // MOV RCX, RAX
        self.emit_load_slot(veslot);
        self.emit(&[0x48, 0x39, 0xc1]); // CMP RCX, RAX
        self.emit(&[0x0f, jcc_ge]);
        let j_vec_exit = self.code.len();
        self.emit_i32(0);

        // 4x unrolled lanes packed via baseline SSE2 MOVQ + PUNPCKLQDQ!
        self.emit_expr(rhs)?;
        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xd0]); // MOVQ XMM2, RAX
        self.emit_inc_slot_by_1(vslot);

        self.emit_expr(rhs)?;
        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xf0]); // MOVQ XMM6, RAX
        self.emit(&[0x66, 0x0f, 0x6c, 0xd6]); // PUNPCKLQDQ XMM2, XMM6
        self.emit_inc_slot_by_1(vslot);

        self.emit_expr(rhs)?;
        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xd8]); // MOVQ XMM3, RAX
        self.emit_inc_slot_by_1(vslot);

        self.emit_expr(rhs)?;
        self.emit(&[0x66, 0x48, 0x0f, 0x6e, 0xf0]); // MOVQ XMM6, RAX
        self.emit(&[0x66, 0x0f, 0x6c, 0xde]); // PUNPCKLQDQ XMM3, XMM6
        self.emit_inc_slot_by_1(vslot);

        self.emit_sse2_vec_accum_xmm4_xmm5(rop);
        let j_vback = self.emit_jmp_placeholder();
        self.patch_rel32(j_vback, vec_top);

        let vec_done = self.code.len();
        self.patch_rel32(j_vec_exit, vec_done);

        self.emit_sse2_hreduce_xmm4_xmm5_to_rax(rop);
        self.emit_sse2_combine_rax_into_slot(acc_slot, rop);

        // Scalar remainder loop (0..3 iterations)
        let rem_top = self.code.len();
        self.emit_load_slot(vslot);
        self.emit(&[0x48, 0x89, 0xc1]);
        self.emit_load_slot(eslot);
        self.emit(&[0x48, 0x39, 0xc1]);
        self.emit(&[0x0f, jcc_ge]);
        let j_rem_exit = self.code.len();
        self.emit_i32(0);
        self.emit_expr(rhs)?;
        self.emit_sse2_combine_rax_into_slot(acc_slot, rop);
        self.emit_inc_slot_by_1(vslot);
        let j_rback = self.emit_jmp_placeholder();
        self.patch_rel32(j_rback, rem_top);

        let done = self.code.len();
        self.patch_rel32(j_done, done);
        self.patch_rel32(j_rem_exit, done);
        self.scopes.pop();
        self.simd_loops_vectorized += 1;
        Ok(true)
    }

    fn emit_block_stmts(&mut self, blk: &Block) -> Result<(), String> {
        self.scopes.push(HashMap::new());
        self.struct_scopes.push(HashMap::new());
        self.enum_scopes.push(HashMap::new());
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
                    LValue::Var(name, _) => {
                        if let Some((_, slots)) = self.lookup_struct_var(name) {
                            self.emit_struct_expr_into_retregs(value)?;
                            for (fi, (_, fslot, _)) in slots.iter().enumerate() {
                                self.emit_mov_rax_from_retreg(fi);
                                self.emit_store_slot(*fslot);
                            }
                        } else if let Some((_, tslot, pslot)) = self.lookup_enum_var(name) {
                            self.emit_enum_expr_into_retregs(value)?;
                            self.emit_store_slot(tslot);
                            self.emit(&[0x48, 0x89, 0xd0]);
                            self.emit_store_slot(pslot);
                        } else {
                            let (slot, kind) = self
                                .lookup_var(name)
                                .ok_or_else(|| format!("undefined variable `{}`", name))?;
                            self.emit_assign_slot(slot, kind, op, value)?;
                        }
                    }
                    LValue::Field { base, field, .. } => {
                        if let Some((_, slots)) = self.lookup_struct_var(base) {
                            let (fslot, fkind) = slots
                                .iter()
                                .find(|(fnm, _, _)| fnm == field)
                                .map(|(_, s, k)| (*s, *k))
                                .ok_or_else(|| format!("unknown field `{}.{}`", base, field))?;
                            self.emit_assign_slot(fslot, fkind, op, value)?;
                        } else {
                            return Err(format!(
                                "`x86_64-fast` undefined struct `{}` in field assignment",
                                base
                            ));
                        }
                    }
                    LValue::TableField { .. } | LValue::Index { .. } => {
                        return Err(
                            "`x86_64-fast` does not support unlowered index/table assignment — use `axiom build`"
                                .into(),
                        );
                    }
                },
                Stmt::Return { value, .. } => {
                    if let Some(v) = value {
                        if self.cur_fn_ret_struct.is_some() {
                            self.emit_struct_expr_into_retregs(v)?;
                            self.emit_return_epilogue()?;
                        } else if self.cur_fn_ret_payload_enum.is_some() {
                            self.emit_enum_expr_into_retregs(v)?;
                            self.emit_return_epilogue()?;
                        } else if !self.try_emit_tail_call(v)? {
                            self.emit_expr(v)?;
                            self.emit_return_epilogue()?;
                        }
                    } else {
                        self.emit_imm64_rax(0);
                        self.emit_return_epilogue()?;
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
                Stmt::ForIn { .. } => {
                    return Err("unlowered `for-in` in x86_64 backend".into());
                }
                Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } => {
                    self.emit_block_stmts(body)?;
                }
                Stmt::Arena { body, .. } => {
                    if self.jit_mode {
                        self.emit_jit_c_call("axiom_arena_enter", &[])?;
                        self.arena_depth += 1;
                    }
                    self.emit_block_stmts(body)?;
                    if let Some(t) = &body.tail {
                        self.emit_expr(t)?;
                    }
                    if self.jit_mode {
                        self.arena_depth -= 1;
                        self.emit_jit_c_call("axiom_arena_exit", &[])?;
                    }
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
        self.enum_scopes.pop();
        self.struct_scopes.pop();
        self.scopes.pop();
        Ok(())
    }

    fn emit_block_value(&mut self, blk: &Block) -> Result<(), String> {
        self.scopes.push(HashMap::new());
        self.struct_scopes.push(HashMap::new());
        self.enum_scopes.push(HashMap::new());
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
        self.enum_scopes.pop();
        self.struct_scopes.pop();
        self.scopes.pop();
        Ok(())
    }

    fn emit_abi_param_to_rax(&mut self, pi: usize) {
        match pi {
            0 => self.emit(&[0x48, 0x89, 0xf8]), // MOV RAX, RDI
            1 => self.emit(&[0x48, 0x89, 0xf0]), // MOV RAX, RSI
            2 => self.emit(&[0x48, 0x89, 0xd0]), // MOV RAX, RDX
            3 => self.emit(&[0x48, 0x89, 0xc8]), // MOV RAX, RCX
            4 => self.emit(&[0x4c, 0x89, 0xc0]), // MOV RAX, R8
            5 => self.emit(&[0x4c, 0x89, 0xc8]), // MOV RAX, R9
            _ => unreachable!(),
        }
    }

    fn emit_function(&mut self, f: &FnDef, module: &Module) -> Result<(), String> {
        let flat_params: usize = f
            .params
            .iter()
            .map(|p| slot_width_for_type(&p.ty, &self.struct_defs, &self.payload_enums))
            .sum();
        if flat_params > 6 {
            return Err(format!(
                "`x86_64-fast` supports up to 6 flattened register parameters (`{}` has {})",
                f.name, flat_params
            ));
        }
        let f_off = self.code.len();
        self.fn_offsets.insert(f.name.clone(), f_off);

        // v3.2 SSA-Direct Register-Allocated x86_64 Machine Codegen (4× Unrolling + Inline AxVec!)
        if !f.memo && !x86_fn_is_self_recursive(f) && !x86_fn_has_direct_simd_loop(f) {
            if let Some(ssa_fn) = crate::opt::ssa::build_verified_ssa_fn_for_codegen(f, module) {
                if let Some(ssa_code) =
                    crate::backend::codegen_ssa_x86_64::emit_ssa_fn_x86_64_with_rt(
                        &ssa_fn,
                        self.jit_mode,
                    )
                {
                    self.code.extend_from_slice(&ssa_code.bytes);
                    for (rel, callee) in ssa_code.call_patches {
                        self.call_patches.push((f_off + rel, callee));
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

        let naive_max_slot =
            flat_params + count_slots_block(&f.body, &self.struct_defs, &self.payload_enums);
        let struct_names: BTreeSet<String> = self.struct_defs.keys().cloned().collect();
        let regalloc_plan = crate::backend::regalloc::compute_linear_scan_plan(
            f,
            flat_params,
            5,
            naive_max_slot,
            &struct_names,
            &self.payload_enums,
            &self.fn_ret_type,
        );
        self.regalloc_reused_regs += regalloc_plan.reused_regs;
        self.stack_spills_avoided += regalloc_plan.spills_avoided;
        self.cur_fn_regalloc = regalloc_plan.var_slots;
        let regalloc_end_slot = regalloc_plan.end_slot;
        let max_slot = naive_max_slot
            .saturating_sub(regalloc_plan.reused_regs)
            .max(regalloc_end_slot)
            .max(5);
        let frame_bytes = (max_slot * 8).div_ceil(16) * 16;

        let ret_struct = match &f.ret_ty {
            TypeExpr::Named(n) if self.struct_defs.contains_key(n) => Some(n.clone()),
            _ => None,
        };
        let ret_payload_enum = match &f.ret_ty {
            TypeExpr::Named(n) if self.payload_enums.contains(n) => Some(n.clone()),
            _ => None,
        };
        let has_agg_param = f
            .params
            .iter()
            .any(|p| slot_width_for_type(&p.ty, &self.struct_defs, &self.payload_enums) > 1);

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
        self.cur_fn_ret_struct = ret_struct;
        self.cur_fn_ret_payload_enum = ret_payload_enum;
        self.cur_fn_has_aggregate_param = has_agg_param;
        self.cur_fn_memo_ptr = None;
        self.scopes.clear();
        self.scopes.push(HashMap::new());
        self.struct_scopes.clear();
        self.struct_scopes.push(HashMap::new());
        self.enum_scopes.clear();
        self.enum_scopes.push(HashMap::new());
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
        let mut abi_idx = 0usize;
        for p in &f.params {
            if let TypeExpr::Named(n) = &p.ty {
                if let Some(sdef) = self.struct_defs.get(n).cloned() {
                    let mut bindings = Vec::with_capacity(sdef.len());
                    for (fname, fk) in sdef {
                        let fslot = self.alloc_slot(None, fk);
                        self.emit_abi_param_to_rax(abi_idx);
                        abi_idx += 1;
                        self.emit_store_slot(fslot);
                        bindings.push((fname, fslot, fk));
                    }
                    if let Some(stop) = self.struct_scopes.last_mut() {
                        stop.insert(p.name.clone(), (n.clone(), bindings));
                    }
                    continue;
                }
                if self.payload_enums.contains(n) {
                    let tslot = self.alloc_slot(None, ValKind::Signed);
                    let pslot = self.alloc_slot(None, ValKind::Unsigned);
                    self.emit_abi_param_to_rax(abi_idx);
                    abi_idx += 1;
                    self.emit_store_slot(tslot);
                    self.emit_abi_param_to_rax(abi_idx);
                    abi_idx += 1;
                    self.emit_store_slot(pslot);
                    if let Some(etop) = self.enum_scopes.last_mut() {
                        etop.insert(p.name.clone(), (n.clone(), tslot, pslot));
                    }
                    continue;
                }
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
            if matches!(p.ty, TypeExpr::Str) {
                self.str_vars.insert(p.name.clone());
            }
            let kind = ValKind::from_type(&p.ty);
            let slot = self.alloc_slot(Some(&p.name), kind);
            self.emit_abi_param_to_rax(abi_idx);
            abi_idx += 1;
            self.emit_store_slot(slot);
        }
        self.next_slot = self.next_slot.max(regalloc_end_slot);

        // Direct-Mapped 2048-Slot L1 Memoization Cache (`@memo`) in x86_64 `--jit` mode!
        if self.jit_mode
            && f.memo
            && flat_params == 1
            && !has_agg_param
            && self.cur_fn_ret_struct.is_none()
            && self.cur_fn_ret_payload_enum.is_none()
        {
            let table = vec![0u64; 2048 * 3].into_boxed_slice();
            let table_ptr = table.as_ptr() as usize as u64;
            self.pinned_memo_tables.push(table);
            self.memo_fn_count += 1;
            self.cur_fn_memo_ptr = Some(table_ptr);

            // Key is in slot 0 (RBX). Index = (RBX & 0x7ff) * 24 bytes!
            self.emit(&[0x48, 0x89, 0xd8]); // MOV RAX, RBX
            self.emit(&[0x48, 0x25, 0xff, 0x07, 0x00, 0x00]); // AND RAX, 0x7ff
            self.emit(&[0x48, 0x8d, 0x04, 0x40]); // LEA RAX, [RAX + RAX*2]
            self.emit(&[0x48, 0xc1, 0xe0, 0x03]); // SHL RAX, 3
            self.emit(&[0x49, 0xba]); // MOV R10, table_ptr
            self.emit_u64(table_ptr);
            self.emit(&[0x49, 0x01, 0xc2]); // ADD R10, RAX
            self.emit(&[0x49, 0x83, 0x3a, 0x00]); // CMP QWORD [R10], 0
            self.emit(&[0x0f, 0x84]); // JE miss
            let j_miss1 = self.code.len();
            self.emit_i32(0);
            self.emit(&[0x49, 0x39, 0x5a, 0x08]); // CMP [R10 + 8], RBX
            self.emit(&[0x0f, 0x85]); // JNE miss
            let j_miss2 = self.code.len();
            self.emit_i32(0);
            self.emit(&[0x49, 0x8b, 0x42, 0x10]); // MOV RAX, [R10 + 16]
            self.emit_epilogue();
            let miss_pos = self.code.len();
            self.patch_rel32(j_miss1, miss_pos);
            self.patch_rel32(j_miss2, miss_pos);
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
            if self.cur_fn_ret_struct.is_some() {
                self.emit_struct_expr_into_retregs(tail)?;
                self.emit_return_epilogue()?;
            } else if self.cur_fn_ret_payload_enum.is_some() {
                self.emit_enum_expr_into_retregs(tail)?;
                self.emit_return_epilogue()?;
            } else if !self.try_emit_tail_call(tail)? {
                self.emit_expr(tail)?;
                self.emit_return_epilogue()?;
            }
        } else {
            self.emit_imm64_rax(0);
            self.emit_return_epilogue()?;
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
                    return Err("unknown x86_64 JIT symbol `axiom_spawn_task`".into());
                };
                let fn_name = match args.first().map(|a| &a.expr) {
                    Some(Expr::Var(n, _)) => n.clone(),
                    _ => return Err("Task.spawn expects worker fn name in x86_64 --jit".into()),
                };
                // LEA RAX, [RIP + rel32] -> patched in finalize() to worker fn address
                self.emit(&[0x48, 0x8d, 0x05]);
                let rel_pos = self.code.len();
                self.emit_u32(0);
                self.fn_addr_patches.push((rel_pos, fn_name));
                self.emit_push_aligned_rax(); // worker fn ptr
                self.emit_expr(&args[1].expr)?;
                self.emit_push_aligned_rax(); // ctx ptr
                self.emit(&[0x5e, 0x48, 0x83, 0xc4, 0x08]); // POP RSI; ADD RSP, 8
                self.emit(&[0x5f, 0x48, 0x83, 0xc4, 0x08]); // POP RDI; ADD RSP, 8
                self.emit(&[0x49, 0xbb]); // MOV R11, imm64
                self.emit_u64(addr);
                self.emit(&[0x41, 0xff, 0xd3]); // CALL R11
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
                    _ => return Err(format!("unknown Vec method `{}.{}` in x86_64 --jit", r, m)),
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
                    "__drop" => "axiom_map_drop",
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
                    "remove" => "axiom_smap_remove",
                    "__drop" => "axiom_smap_drop",
                    _ => {
                        return Err(format!(
                            "unknown Map<str,V> method `{}.{}` in x86_64 --jit",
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
                    "__retain" => "axiom_chan_retain",
                    "__drop" => "axiom_chan_drop",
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
                        "save_gguf" => "axiom_tensor_save_gguf",
                        "quantize_q4" => "axiom_tensor_quantize_q4",
                        "matmul_q4" => "axiom_tensor_matmul_q4",
                        "transpose" => "axiom_tensor_transpose",
                        "silu" => "axiom_tensor_silu",
                        "rope" => "axiom_tensor_rope",
                        "argmax" => "axiom_tensor_argmax",
                        "__drop" => "axiom_tensor_drop",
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
            (r, m) if self.kv_vars.contains(r) => {
                let sym = match m {
                    "append" => "axiom_kv_append",
                    "len" => "axiom_kv_len",
                    "attend" => "axiom_kv_attend",
                    "__drop" => "axiom_kv_drop",
                    _ => {
                        return Err(format!(
                            "unknown KvCache method `{}.{}` in x86_64 --jit",
                            r, m
                        ))
                    }
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
            (r, m) if self.router_vars.contains(r) => {
                if m == "route_fn" {
                    let Some((addr, _)) = crate::backend::jit_rt::lookup_jit_runtime_symbol(
                        "axiom_http_router_route_fn",
                    ) else {
                        return Err("unknown x86_64 JIT symbol `axiom_http_router_route_fn`".into());
                    };
                    let fn_name = match args.get(2).map(|a| &a.expr) {
                        Some(Expr::Var(n, _)) => n.clone(),
                        _ => {
                            return Err(
                                "HttpRouter.route_fn expects a function name as 3rd arg in x86_64 --jit"
                                    .into(),
                            )
                        }
                    };
                    let (slot, _) = self
                        .lookup_var(r)
                        .ok_or_else(|| format!("undefined x86_64 JIT handle `{}`", r))?;
                    self.emit_load_slot(slot);
                    self.emit_push_aligned_rax(); // router handle
                    self.emit_expr(&args[0].expr)?;
                    self.emit_push_aligned_rax(); // method
                    self.emit_expr(&args[1].expr)?;
                    self.emit_push_aligned_rax(); // path
                                                  // LEA RAX, [RIP + rel32] -> patched in finalize() to handler function address
                    self.emit(&[0x48, 0x8d, 0x05]);
                    let rel_pos = self.code.len();
                    self.emit_u32(0);
                    self.fn_addr_patches.push((rel_pos, fn_name));
                    self.emit_push_aligned_rax(); // handler fn ptr
                    for ri in (0..4).rev() {
                        match ri {
                            0 => self.emit(&[0x5f]), // POP RDI
                            1 => self.emit(&[0x5e]), // POP RSI
                            2 => self.emit(&[0x5a]), // POP RDX
                            3 => self.emit(&[0x59]), // POP RCX
                            _ => unreachable!(),
                        }
                        self.emit(&[0x48, 0x83, 0xc4, 0x08]); // ADD RSP, 8
                    }
                    self.emit(&[0x49, 0xbb]); // MOV R11, imm64
                    self.emit_u64(addr);
                    self.emit(&[0x41, 0xff, 0xd3]); // CALL R11
                    return Ok(());
                }
                let sym = match m {
                    "route" => "axiom_http_router_route",
                    "route_method" => "axiom_http_router_route_method",
                    "serve" => "axiom_http_router_serve",
                    "serve_async" => "axiom_http_router_serve_async",
                    "__drop" => "axiom_http_router_drop",
                    _ => {
                        return Err(format!(
                            "unknown HttpRouter method `{}.{}` in x86_64 --jit",
                            r, m
                        ))
                    }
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
                    _ => return Err(format!("unknown Gguf method `{}.{}` in x86_64 --jit", r, m)),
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
                    _ => {
                        return Err(format!(
                            "unknown JsonDoc method `{}.{}` in x86_64 --jit",
                            r, m
                        ))
                    }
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
                    _ => {
                        return Err(format!(
                            "unknown Tokenizer method `{}.{}` in x86_64 --jit",
                            r, m
                        ))
                    }
                };
                self.emit_jit_c_handle_method(sym, r, args)
            }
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

        // Patch all LEA RAX, [RIP + rel32] handler function-pointer sites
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
            emitter.emit_function(f, &m)?;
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
        simd_loops_vectorized: emitter.simd_loops_vectorized,
        regalloc_reused_regs: emitter.regalloc_reused_regs,
        stack_spills_avoided: emitter.stack_spills_avoided,
        ssa_direct_fns: emitter.ssa_direct_fns,
        ssa_loops_unrolled: emitter.ssa_loops_unrolled,
        ssa_spills_used: emitter.ssa_spills_used,
        ssa_f64_ops: emitter.ssa_f64_ops,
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
            emitter.emit_function(f, &m)?;
        }
    }
    emitter.finalize()?;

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
        Err("native zero-disk JIT supports Apple Silicon macOS (ARM64) and Linux x86_64".into())
    }
}

fn x86_expr_is_pure_simd_lane(e: &Expr, acc_name: &str) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) => true,
        Expr::Var(v, _) => v != acc_name,
        Expr::Unary { expr, .. } | Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => {
            x86_expr_is_pure_simd_lane(expr, acc_name)
        }
        Expr::Binary { lhs, rhs, .. } => {
            x86_expr_is_pure_simd_lane(lhs, acc_name) && x86_expr_is_pure_simd_lane(rhs, acc_name)
        }
        _ => false,
    }
}

fn x86_expr_has_non_trivial_op(e: &Expr) -> bool {
    matches!(e, Expr::Binary { .. } | Expr::Unary { .. })
}

fn x86_fn_is_self_recursive(f: &FnDef) -> bool {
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

fn x86_fn_has_direct_simd_loop(f: &FnDef) -> bool {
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
                    if x86_expr_is_pure_simd_lane(rhs, acc) && x86_expr_has_non_trivial_op(rhs) {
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
