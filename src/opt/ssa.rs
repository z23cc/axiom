//! Axiom v2.2 True SSA Middle-End IR & Unified Optimization Pipeline (`src/opt/ssa.rs`).
//!
//! Converges scattered AST/backend optimizations into a real Static Single Assignment (SSA)
//! intermediate representation (`SsaModule` / `SsaFn` / `BasicBlock` / `PhiNode` / `SsaInst`)
//! feeding LLVM, Apple Silicon ARM64 `MAP_JIT`, and Linux x86_64 `mmap` JIT uniformly:
//!
//!   1. **Explicit CFG Construction** with structured region tracking (`Seq`/`If`/`While`/`ForRange`).
//!   2. **Cooper–Harvey–Kennedy Dominator Tree & Dominance Frontiers** (`idom`, `DF`).
//!   3. **Cytron et al. Minimal SSA Construction (`mem2reg`)**: iterated dominance-frontier
//!      `Phi` placement and dominator-tree variable renaming.
//!   4. **SCCP (Sparse Conditional Constant Propagation — Wegman & Zadeck)**: folds constants
//!      through `Phi` nodes and conditional branches, pruning dead branches & unreachable blocks.
//!   5. **GVN (Dominator-Scoped Global Value Numbering / Cross-Block CSE)**: normalizes
//!      commutative binary ops (`a + b == b + a`), applies algebraic identities, and eliminates
//!      redundant computations across dominated blocks.
//!   6. **LICM (Natural Loop Detection & Loop-Invariant Code Motion)**: detects dominator
//!      back-edges and hoists pure loop-invariant computations into loop preheaders.
//!   7. **SSA Induction-Variable Bounds-Check Elimination**: proves `0 <= iv < vec.len()` on
//!      SSA loop phis and lowers `VecGet`/`VecSet` to unchecked accesses.
//!   8. **Copy Propagation + Reverse Mark-Sweep SSA Dead Code Elimination (DCE)**.
//!   9. **Formal SSA Invariant Verifier (`verify_ssa`)**: verifies single-definition and strict
//!      dominance of every use and phi incoming operand before structured De-SSA writeback!

use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

mod inline;
mod lower;
mod normalize;
mod passes;
mod reconstruct;
pub mod simd;

pub use simd::{detect_ssa_simd_loops, SsaSimdKind, SsaSimdLoop};

use inline::inline_small_pure_fns;
use reconstruct::reconstruct_ast_from_ssa;

pub type BlockId = usize;
pub type ValueId = usize;

#[derive(Debug, Clone, Default)]
pub struct SsaOptStats {
    pub fns_inlined: usize,
    pub functions_lowered: usize,
    pub functions_rewritten: usize,
    pub basic_blocks_built: usize,
    pub phis_inserted: usize,
    pub constants_folded: usize,
    pub branches_pruned: usize,
    pub gvn_eliminated: usize,
    pub licm_hoisted: usize,
    pub bounds_elided: usize,
    pub dce_removed: usize,
    pub verified_fns: usize,
}

impl SsaOptStats {
    pub fn any_opt(&self) -> bool {
        self.fns_inlined > 0
            || self.constants_folded > 0
            || self.branches_pruned > 0
            || self.gvn_eliminated > 0
            || self.licm_hoisted > 0
            || self.bounds_elided > 0
            || self.dce_removed > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SsaType {
    U64,
    I64,
    F64,
    Bool,
    Str,
    Ptr(String),
    Unit,
    Agg(TypeExpr),
}

impl SsaType {
    pub fn from_type_expr(ty: &TypeExpr) -> Self {
        match ty {
            TypeExpr::U64 | TypeExpr::Key(_) => SsaType::U64,
            TypeExpr::I64 => SsaType::I64,
            TypeExpr::F64 => SsaType::F64,
            TypeExpr::Bool => SsaType::Bool,
            TypeExpr::Str => SsaType::Str,
            TypeExpr::Unit => SsaType::Unit,
            TypeExpr::Named(n) => SsaType::Ptr(n.clone()),
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => Self::from_type_expr(inner),
            _ => SsaType::U64,
        }
    }

    pub(crate) fn from_type_expr_full(ty: &TypeExpr, module: &SsaLowering) -> Self {
        match ty {
            TypeExpr::U64 => SsaType::U64,
            TypeExpr::I64 => SsaType::I64,
            TypeExpr::F64 => SsaType::F64,
            TypeExpr::Bool => SsaType::Bool,
            TypeExpr::Str => SsaType::Str,
            TypeExpr::Unit => SsaType::Unit,
            TypeExpr::Key(_) | TypeExpr::Typestate(_, _) | TypeExpr::Union(_) => {
                SsaType::Agg(ty.clone())
            }
            TypeExpr::Named(n) => {
                if module.is_aggregate(n) {
                    SsaType::Agg(TypeExpr::Named(n.clone()))
                } else {
                    SsaType::Ptr(n.clone())
                }
            }
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                Self::from_type_expr_full(inner, module)
            }
        }
    }

    pub fn to_type_expr(&self) -> TypeExpr {
        match self {
            SsaType::U64 => TypeExpr::U64,
            SsaType::I64 => TypeExpr::I64,
            SsaType::F64 => TypeExpr::F64,
            SsaType::Bool => TypeExpr::Bool,
            SsaType::Str => TypeExpr::Str,
            SsaType::Ptr(n) => TypeExpr::Named(n.clone()),
            SsaType::Unit => TypeExpr::Unit,
            SsaType::Agg(ty) => ty.clone(),
        }
    }

    pub fn display(&self) -> String {
        match self {
            SsaType::U64 => "u64".into(),
            SsaType::I64 => "i64".into(),
            SsaType::F64 => "f64".into(),
            SsaType::Bool => "bool".into(),
            SsaType::Str => "str".into(),
            SsaType::Ptr(n) => format!("ptr<{}>", n),
            SsaType::Unit => "unit".into(),
            SsaType::Agg(ty) => ty.display(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsaWorkerKind {
    ParFor,
    ParTask,
    Spawn,
}

#[derive(Debug, Clone)]
pub enum SsaTableOp {
    Load {
        table: String,
        key: ValueId,
        field: String,
        ty: TypeExpr,
    },
    Store {
        table: String,
        key: ValueId,
        field: String,
        val: ValueId,
        ty: TypeExpr,
    },
    Insert {
        table: String,
        args: Vec<ValueId>,
    },
    Len {
        table: String,
    },
    Clear {
        table: String,
    },
    Reserve {
        table: String,
        cap: ValueId,
    },
    FillSeq {
        table: String,
        n: ValueId,
        start: ValueId,
    },
    Sum {
        table: String,
        col: String,
    },
    AddAll {
        table: String,
        col: String,
        delta: ValueId,
    },
    MapGpu {
        table: String,
        col: String,
        mul: ValueId,
        add: ValueId,
    },
    MapReduceSumGpu {
        table: String,
        col: String,
        mul: ValueId,
        add: ValueId,
    },
    GpuApply {
        table: String,
        col: String,
        gpu_fn: String,
        extra: Option<ValueId>,
    },
    GpuApply2 {
        table: String,
        col_a: String,
        col_b: String,
        gpu_fn: String,
        extra: Option<ValueId>,
    },
}

#[derive(Debug, Clone)]
pub struct PhiNode {
    pub id: ValueId,
    pub var_name: String,
    pub ty: SsaType,
    pub incoming: Vec<(BlockId, ValueId)>,
}

#[derive(Debug, Clone)]
pub enum SsaOp {
    Param(usize, String),
    ConstInt(i128),
    ConstFloat(f64),
    ConstBool(bool),
    ConstStr(String),
    Copy(ValueId),
    BinOp {
        op: BinOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    UnaryOp {
        op: UnaryOp,
        val: ValueId,
    },
    Call {
        callee: String,
        args: Vec<(ParamMode, ValueId)>,
        pure: bool,
    },
    /// Runtime ABI calls always have effects and cannot be hoisted or discarded.
    RuntimeCall {
        callee: String,
        args: Vec<(ParamMode, ValueId)>,
    },
    MethodCall {
        receiver_val: Option<ValueId>,
        receiver_name: String,
        method: String,
        args: Vec<(ParamMode, ValueId)>,
        pure: bool,
    },
    VecGet {
        vec_name: String,
        vec_val: ValueId,
        idx: ValueId,
        unchecked: bool,
    },
    VecSet {
        vec_name: String,
        vec_val: ValueId,
        idx: ValueId,
        val: ValueId,
        unchecked: bool,
    },
    VecLen {
        vec_name: String,
        vec_val: ValueId,
    },
    /// Branchless conditional select (`cond ? then_val : else_val`) -> ARM64 `CSEL` / x86_64 `CMOV`!
    Select {
        cond: ValueId,
        then_val: ValueId,
        else_val: ValueId,
    },
    /// IEEE 802.3 8-step CRC32 (`0xEDB88320`) on 32-bit `val` -> ARM64 `CRC32B Wd, Wn, WZR`!
    Crc32Byte {
        val: ValueId,
    },
    // General full-SSA operations (no AST fallback needed in LLVM/ARM64/x86_64):
    ConstUnit,
    ParamPtr(usize, String),
    FnAddr(String),
    Alloca(TypeExpr),
    Load {
        ptr: ValueId,
        ty: TypeExpr,
    },
    Store {
        ptr: ValueId,
        val: ValueId,
    },
    FieldAddr {
        ptr: ValueId,
        struct_name: String,
        field_idx: usize,
        field_ty: TypeExpr,
    },
    StructInit {
        name: String,
        fields: Vec<ValueId>,
    },
    FieldGet {
        base: ValueId,
        struct_name: String,
        field_idx: usize,
    },
    VariantInit {
        typestate: String,
        variant_idx: usize,
        fields: Vec<ValueId>,
    },
    VariantTag {
        base: ValueId,
        typestate: String,
    },
    VariantField {
        base: ValueId,
        typestate: String,
        variant_idx: usize,
        field_idx: usize,
        field_ty: TypeExpr,
    },
    ExternCall {
        callee: String,
        args: Vec<ValueId>,
        ret_ty: TypeExpr,
    },
    IntToBool(ValueId),
    ByteToBool(ValueId),
    BoxI64(ValueId),
    UnboxI64 {
        val: ValueId,
        to_ty: TypeExpr,
    },
    Coerce {
        val: ValueId,
        to_ty: TypeExpr,
    },
    Print {
        args: Vec<ValueId>,
    },
    Assert {
        cond: ValueId,
    },
    Trap,
    GlobalClockNow,
    GlobalRandNext,
    GlobalAuditRecord,
    TableOp(SsaTableOp),
    ParForCall {
        start: ValueId,
        end: ValueId,
        worker: String,
        captures: Vec<ValueId>,
    },
    ParallelCall {
        workers: Vec<String>,
        captures: Vec<ValueId>,
    },
    SpawnCall {
        worker: String,
        captures: Vec<ValueId>,
    },
    CtxLoad {
        ctx_ptr: ValueId,
        idx: usize,
        ty: TypeExpr,
    },
    // Pre-SSA memory ops eliminated completely by `mem2reg`!
    LoadVar(String),
    StoreVar(String, ValueId),
}

impl SsaOp {
    pub fn is_pure(&self) -> bool {
        match self {
            SsaOp::Param(_, _)
            | SsaOp::ParamPtr(_, _)
            | SsaOp::ConstInt(_)
            | SsaOp::ConstFloat(_)
            | SsaOp::ConstBool(_)
            | SsaOp::ConstStr(_)
            | SsaOp::ConstUnit
            | SsaOp::FnAddr(_)
            | SsaOp::Copy(_)
            | SsaOp::UnaryOp { .. }
            | SsaOp::VecLen { .. }
            | SsaOp::Select { .. }
            | SsaOp::Crc32Byte { .. }
            | SsaOp::StructInit { .. }
            | SsaOp::FieldGet { .. }
            | SsaOp::VariantInit { .. }
            | SsaOp::VariantTag { .. }
            | SsaOp::VariantField { .. }
            | SsaOp::IntToBool(_)
            | SsaOp::ByteToBool(_)
            | SsaOp::BoxI64(_)
            | SsaOp::UnboxI64 { .. }
            | SsaOp::Coerce { .. } => true,
            SsaOp::BinOp { op, .. } => !matches!(op, BinOp::Div | BinOp::Mod),
            SsaOp::Call { pure, .. } => *pure,
            SsaOp::MethodCall { pure, .. } => *pure,
            SsaOp::VecGet { .. } => true,
            _ => false,
        }
    }

    pub fn is_hoistable_pure(&self) -> bool {
        match self {
            SsaOp::ConstInt(_)
            | SsaOp::ConstFloat(_)
            | SsaOp::ConstBool(_)
            | SsaOp::ConstStr(_)
            | SsaOp::Copy(_)
            | SsaOp::UnaryOp { .. }
            | SsaOp::VecLen { .. }
            | SsaOp::Select { .. }
            | SsaOp::Crc32Byte { .. }
            | SsaOp::FieldGet { .. }
            | SsaOp::VariantTag { .. }
            | SsaOp::IntToBool(_)
            | SsaOp::ByteToBool(_) => true,
            SsaOp::BinOp { op, .. } => !matches!(op, BinOp::Div | BinOp::Mod),
            _ => false,
        }
    }

    pub fn operands(&self) -> Vec<ValueId> {
        match self {
            SsaOp::Copy(v)
            | SsaOp::UnaryOp { val: v, .. }
            | SsaOp::StoreVar(_, v)
            | SsaOp::Crc32Byte { val: v } => vec![*v],
            SsaOp::BinOp { lhs, rhs, .. } => vec![*lhs, *rhs],
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => vec![*cond, *then_val, *else_val],
            SsaOp::RuntimeCall { args, .. } | SsaOp::Call { args, .. } => {
                args.iter().map(|(_, v)| *v).collect()
            }
            SsaOp::MethodCall {
                receiver_val, args, ..
            } => {
                let mut out = Vec::with_capacity(args.len() + 1);
                if let Some(rv) = receiver_val {
                    out.push(*rv);
                }
                out.extend(args.iter().map(|(_, v)| *v));
                out
            }
            SsaOp::VecGet { vec_val, idx, .. } => vec![*vec_val, *idx],
            SsaOp::VecSet {
                vec_val, idx, val, ..
            } => vec![*vec_val, *idx, *val],
            SsaOp::VecLen { vec_val, .. } => vec![*vec_val],
            SsaOp::Load { ptr, .. }
            | SsaOp::FieldAddr { ptr, .. }
            | SsaOp::FieldGet { base: ptr, .. }
            | SsaOp::VariantTag { base: ptr, .. }
            | SsaOp::VariantField { base: ptr, .. }
            | SsaOp::IntToBool(ptr)
            | SsaOp::ByteToBool(ptr)
            | SsaOp::BoxI64(ptr)
            | SsaOp::UnboxI64 { val: ptr, .. }
            | SsaOp::Coerce { val: ptr, .. }
            | SsaOp::Assert { cond: ptr }
            | SsaOp::CtxLoad { ctx_ptr: ptr, .. } => vec![*ptr],
            SsaOp::Store { ptr, val } => vec![*ptr, *val],
            SsaOp::StructInit { fields, .. }
            | SsaOp::VariantInit { fields, .. }
            | SsaOp::ExternCall { args: fields, .. }
            | SsaOp::Print { args: fields }
            | SsaOp::ParallelCall {
                captures: fields, ..
            }
            | SsaOp::SpawnCall {
                captures: fields, ..
            } => fields.clone(),
            SsaOp::ParForCall {
                start,
                end,
                captures,
                ..
            } => {
                let mut out = vec![*start, *end];
                out.extend(captures.iter().copied());
                out
            }
            SsaOp::TableOp(top) => match top {
                SsaTableOp::Load { key, .. } => vec![*key],
                SsaTableOp::Store { key, val, .. } => vec![*key, *val],
                SsaTableOp::Insert { args, .. } => args.clone(),
                SsaTableOp::Reserve { cap, .. } => vec![*cap],
                SsaTableOp::FillSeq { n, start, .. } => vec![*n, *start],
                SsaTableOp::AddAll { delta, .. } => vec![*delta],
                SsaTableOp::MapGpu { mul, add, .. }
                | SsaTableOp::MapReduceSumGpu { mul, add, .. } => vec![*mul, *add],
                SsaTableOp::GpuApply { extra, .. } | SsaTableOp::GpuApply2 { extra, .. } => {
                    extra.iter().copied().collect()
                }
                SsaTableOp::Len { .. } | SsaTableOp::Clear { .. } | SsaTableOp::Sum { .. } => {
                    Vec::new()
                }
            },
            _ => Vec::new(),
        }
    }

    pub fn remap_operands(&mut self, map: &HashMap<ValueId, ValueId>) {
        let r = |v: &mut ValueId| {
            let mut cur = *v;
            let mut guard = 0;
            while let Some(&next) = map.get(&cur) {
                if next == cur || guard > 32 {
                    break;
                }
                cur = next;
                guard += 1;
            }
            *v = cur;
        };
        match self {
            SsaOp::Copy(v) | SsaOp::UnaryOp { val: v, .. } | SsaOp::StoreVar(_, v) => r(v),
            SsaOp::BinOp { lhs, rhs, .. } => {
                r(lhs);
                r(rhs);
            }
            SsaOp::RuntimeCall { args, .. } | SsaOp::Call { args, .. } => {
                for (_, v) in args {
                    r(v);
                }
            }
            SsaOp::MethodCall {
                receiver_val, args, ..
            } => {
                if let Some(rv) = receiver_val {
                    r(rv);
                }
                for (_, v) in args {
                    r(v);
                }
            }
            SsaOp::VecGet { vec_val, idx, .. } => {
                r(vec_val);
                r(idx);
            }
            SsaOp::VecSet {
                vec_val, idx, val, ..
            } => {
                r(vec_val);
                r(idx);
                r(val);
            }
            SsaOp::VecLen { vec_val, .. } => r(vec_val),
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => {
                r(cond);
                r(then_val);
                r(else_val);
            }
            SsaOp::Crc32Byte { val } => r(val),
            SsaOp::Load { ptr, .. }
            | SsaOp::FieldAddr { ptr, .. }
            | SsaOp::FieldGet { base: ptr, .. }
            | SsaOp::VariantTag { base: ptr, .. }
            | SsaOp::VariantField { base: ptr, .. }
            | SsaOp::IntToBool(ptr)
            | SsaOp::ByteToBool(ptr)
            | SsaOp::BoxI64(ptr)
            | SsaOp::UnboxI64 { val: ptr, .. }
            | SsaOp::Coerce { val: ptr, .. }
            | SsaOp::Assert { cond: ptr }
            | SsaOp::CtxLoad { ctx_ptr: ptr, .. } => r(ptr),
            SsaOp::Store { ptr, val } => {
                r(ptr);
                r(val);
            }
            SsaOp::StructInit { fields, .. }
            | SsaOp::VariantInit { fields, .. }
            | SsaOp::ExternCall { args: fields, .. }
            | SsaOp::Print { args: fields }
            | SsaOp::ParallelCall {
                captures: fields, ..
            }
            | SsaOp::SpawnCall {
                captures: fields, ..
            } => {
                for v in fields {
                    r(v);
                }
            }
            SsaOp::ParForCall {
                start,
                end,
                captures,
                ..
            } => {
                r(start);
                r(end);
                for v in captures {
                    r(v);
                }
            }
            SsaOp::TableOp(top) => match top {
                SsaTableOp::Load { key, .. } => r(key),
                SsaTableOp::Store { key, val, .. } => {
                    r(key);
                    r(val);
                }
                SsaTableOp::Insert { args, .. } => {
                    for v in args {
                        r(v);
                    }
                }
                SsaTableOp::Reserve { cap, .. } => r(cap),
                SsaTableOp::FillSeq { n, start, .. } => {
                    r(n);
                    r(start);
                }
                SsaTableOp::AddAll { delta, .. } => r(delta),
                SsaTableOp::MapGpu { mul, add, .. }
                | SsaTableOp::MapReduceSumGpu { mul, add, .. } => {
                    r(mul);
                    r(add);
                }
                SsaTableOp::GpuApply { extra, .. } | SsaTableOp::GpuApply2 { extra, .. } => {
                    if let Some(v) = extra {
                        r(v);
                    }
                }
                SsaTableOp::Len { .. } | SsaTableOp::Clear { .. } | SsaTableOp::Sum { .. } => {}
            },
            _ => {}
        }
    }
}

#[derive(Debug, Clone)]
pub struct SsaInst {
    pub id: ValueId,
    pub ty: SsaType,
    pub op: SsaOp,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminator {
    Jump(BlockId),
    Branch {
        cond: ValueId,
        then_bb: BlockId,
        else_bb: BlockId,
    },
    Return(Option<ValueId>),
    Unreachable,
}

#[derive(Debug, Clone)]
pub struct BasicBlock {
    pub id: BlockId,
    pub label: String,
    pub phis: Vec<PhiNode>,
    pub insts: Vec<SsaInst>,
    pub term: Terminator,
    pub preds: Vec<BlockId>,
    pub succs: Vec<BlockId>,
}

/// Structured region mirror kept alongside the CFG for 100% sound De-SSA reconstruction.
#[derive(Debug, Clone)]
enum Region {
    Block(BlockId),
    Seq(Vec<Region>),
    If {
        cond_bb: BlockId,
        then_entry: BlockId,
        then_region: Box<Region>,
        then_exit: BlockId,
        else_entry: BlockId,
        else_region: Box<Region>,
        else_exit: BlockId,
        merge_bb: BlockId,
    },
    While {
        preheader_bb: BlockId,
        header_bb: BlockId,
        body_region: Box<Region>,
        latch_bb: BlockId,
    },
    ForRange {
        var: String,
        preheader_bb: BlockId,
        start_val: ValueId,
        end_val: ValueId,
        header_bb: BlockId,
        iv_phi_id: ValueId,
        body_region: Box<Region>,
        latch_bb: BlockId,
    },
}

#[derive(Debug, Clone)]
pub struct SsaFn {
    pub name: String,
    pub params: Vec<(String, SsaType, ValueId)>,
    pub ret_ty: SsaType,
    pub blocks: Vec<BasicBlock>,
    pub entry: BlockId,
    pub next_val: ValueId,
    pub idom: Vec<Option<BlockId>>,
    pub dom_children: Vec<Vec<BlockId>>,
    pub dom_frontiers: Vec<BTreeSet<BlockId>>,
    region: Region,
    pub stats: SsaOptStats,
    pub modified: bool,
    pub has_early_return: bool,
    pub var_types: BTreeMap<String, SsaType>,
    pub is_full_ssa: bool,
    pub param_modes: Vec<ParamMode>,
    pub proven_ops: BTreeSet<ValueId>,
    pub worker_kind: Option<SsaWorkerKind>,
}

#[derive(Debug, Clone)]
pub struct SsaModule {
    pub name: String,
    pub functions: Vec<SsaFn>,
    pub stats: SsaOptStats,
}

// ============================================================================
// PUBLIC ENTRY POINTS
// ============================================================================

pub(crate) fn inline_small_pure_fns_for_codegen(m: &mut Module) -> usize {
    inline_small_pure_fns(m)
}

/// Lower a module to true SSA IR, run cross-function inlining + unified optimization pipeline
/// (Inline -> Dominators -> Minimal SSA -> SCCP -> GVN -> LICM -> SSA Bounds Elision -> DCE -> Verify),
/// and write back optimized functions cleanly so LLVM, ARM64 JIT, and x86_64 JIT all benefit!
pub fn optimize_module_ssa(m: &mut Module) -> SsaOptStats {
    let mut total = SsaOptStats {
        fns_inlined: inline_small_pure_fns(m),
        ..Default::default()
    };
    let fn_sigs = collect_fn_sigs(m);

    for item in &mut m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() || f.tier == Tier::Gpu {
                continue;
            }
            if !is_fn_ssa_eligible(f) {
                continue;
            }
            let Some(mut ssa_fn) = build_ssa_fn(f, &fn_sigs) else {
                continue;
            };
            total.functions_lowered += 1;
            total.basic_blocks_built += ssa_fn.blocks.len();

            ssa_fn.run_pipeline();

            let verified = ssa_fn.verify_ssa().is_ok();
            if verified {
                total.verified_fns += 1;
            }
            total.phis_inserted += ssa_fn.stats.phis_inserted;
            total.constants_folded += ssa_fn.stats.constants_folded;
            total.branches_pruned += ssa_fn.stats.branches_pruned;
            total.gvn_eliminated += ssa_fn.stats.gvn_eliminated;
            total.licm_hoisted += ssa_fn.stats.licm_hoisted;
            total.bounds_elided += ssa_fn.stats.bounds_elided;
            total.dce_removed += ssa_fn.stats.dce_removed;

            if verified && ssa_fn.modified && !ssa_fn.has_early_return {
                if let Some(new_body) = reconstruct_ast_from_ssa(&ssa_fn, f.body.span) {
                    f.body = new_body;
                    total.functions_rewritten += 1;
                }
            }
        }
    }
    total
}

/// Lookup tables over one module. Building them costs O(module), so build one value per
/// compile and share it between all functions (and threads).
pub(crate) struct SsaLowering<'a> {
    structs: HashMap<&'a str, &'a StructDef>,
    typestates: HashMap<&'a str, &'a TypestateDef>,
    tables: HashMap<&'a str, &'a TableDef>,
    fns: HashMap<&'a str, &'a FnDef>,
    extern_fns: HashMap<&'a str, &'a ExternFnDef>,
    sigs: BTreeMap<String, FnSigInfo>,
}
impl<'a> SsaLowering<'a> {
    pub(crate) fn new(module: &'a Module) -> Self {
        let mut index = Self {
            structs: HashMap::new(),
            typestates: HashMap::new(),
            tables: HashMap::new(),
            fns: HashMap::new(),
            extern_fns: HashMap::new(),
            sigs: collect_fn_sigs(module),
        };
        for item in &module.items {
            match item {
                Item::Struct(s) => {
                    index.structs.insert(&s.name, s);
                }
                Item::Typestate(t) => {
                    index.typestates.insert(&t.name, t);
                }
                Item::Table(t) => {
                    index.tables.insert(&t.name, t);
                }
                Item::Fn(f) => {
                    index.fns.insert(&f.name, f);
                }
                Item::ExternFn(f) => {
                    index.extern_fns.insert(&f.name, f);
                }
                _ => {}
            }
        }
        index
    }

    pub(crate) fn is_pure(&self, callee: &str) -> bool {
        self.sigs.get(callee).is_some_and(|s| s.is_pure)
    }

    fn is_aggregate(&self, name: &str) -> bool {
        self.structs.contains_key(name) || self.typestates.contains_key(name)
    }

    /// Verified CFG with variables promoted, before target-specific speculation.
    pub(crate) fn promoted(&self, f: &FnDef) -> Option<SsaFn> {
        if !f.type_params.is_empty() || f.tier == Tier::Gpu || f.memo {
            return None;
        }
        let f = normalize::prepare(f, self)?;
        let ssa = build_ssa_fn(&f, &self.sigs)?;
        if ssa.blocks.iter().any(|bb| {
            bb.insts.iter().any(|inst| {
                matches!(&inst.op, SsaOp::Call { callee, .. } if !self.fns.contains_key(callee.as_str()))
            })
        }) {
            return None;
        }
        ssa.verify_ssa().ok()?;
        Some(ssa)
    }

    /// `promoted` plus the unified SSA middle-end optimization pipeline (SCCP, GVN, LICM,
    /// SSA bounds elision, DCE) without target-specific if-conversion or CRC32 lowering.
    pub(crate) fn promoted_optimized(&self, f: &FnDef) -> Option<SsaFn> {
        let mut ssa_fn = self.promoted(f)?;
        ssa_fn.run_pipeline();
        ssa_fn.verify_ssa().is_ok().then_some(ssa_fn)
    }

    /// `promoted` plus the optimization pipeline both native emitters expect.
    pub(crate) fn for_codegen(&self, f: &FnDef) -> Option<SsaFn> {
        let mut ssa_fn = self.promoted(f)?;
        ssa_fn.run_pipeline();
        ssa_fn.if_convert_diamonds();
        ssa_fn.recognize_crc32_idioms();
        ssa_fn.merge_linear_blocks();
        ssa_fn.verify_ssa().is_ok().then_some(ssa_fn)
    }

    /// Complete AST -> SSA IR lowering covering 100% of Axiom constructs (structs, enums,
    /// unions, tables, mut params, strings, extern fn, concurrency, arena, match, etc.).
    pub(crate) fn lower_full(
        &self,
        f: &FnDef,
        proven_fn: bool,
        par_counter: &mut usize,
    ) -> Result<(SsaFn, Vec<SsaFn>), String> {
        lower::lower_fn_to_full_ssa(f, self, proven_fn, par_counter)
    }
}

/// Lowers one function. It indexes the whole module, so a loop over functions must share
/// one `SsaLowering` instead.
pub fn build_verified_ssa_fn_for_codegen(f: &FnDef, m: &Module) -> Option<SsaFn> {
    SsaLowering::new(m).for_codegen(f)
}

/// Lexically alpha-rename shadowed or sibling block-scoped `let` bindings so functions
/// with multiple loops/branches reusing names (e.g. HeapSort) lower cleanly into Pruned SSA!
fn alpha_rename_fn_body(f: &mut FnDef) {
    let mut seen: BTreeSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
    let mut scopes: Vec<HashMap<String, String>> = vec![HashMap::new()];
    let mut counter = 0usize;
    alpha_rename_block(&mut f.body, &mut scopes, &mut seen, &mut counter);
}

fn lookup_alpha(scopes: &[HashMap<String, String>], name: &str) -> Option<String> {
    for sc in scopes.iter().rev() {
        if let Some(mapped) = sc.get(name) {
            return Some(mapped.clone());
        }
    }
    None
}

fn alpha_rename_expr(e: &mut Expr, scopes: &[HashMap<String, String>]) {
    match e {
        Expr::Var(n, _) => {
            if let Some(m) = lookup_alpha(scopes, n) {
                *n = m;
            }
        }
        Expr::Unary { expr, .. } => alpha_rename_expr(expr, scopes),
        Expr::Binary { lhs, rhs, .. } => {
            alpha_rename_expr(lhs, scopes);
            alpha_rename_expr(rhs, scopes);
        }
        Expr::Call { args, .. } => {
            for a in args {
                alpha_rename_expr(&mut a.expr, scopes);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            if let Some(m) = lookup_alpha(scopes, receiver) {
                *receiver = m;
            }
            for a in args {
                alpha_rename_expr(&mut a.expr, scopes);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            alpha_rename_expr(receiver, scopes);
            for a in args {
                alpha_rename_expr(&mut a.expr, scopes);
            }
        }
        Expr::FieldAccess { expr, .. } => alpha_rename_expr(expr, scopes),
        Expr::Sanitize { expr: inner, .. } | Expr::Declassify { expr: inner, .. } => {
            alpha_rename_expr(inner, scopes);
        }
        Expr::StructLit { fields, .. } => {
            for (_, v) in fields {
                alpha_rename_expr(v, scopes);
            }
        }
        _ => {}
    }
}

fn alpha_rename_block(
    blk: &mut Block,
    scopes: &mut Vec<HashMap<String, String>>,
    seen: &mut BTreeSet<String>,
    counter: &mut usize,
) {
    scopes.push(HashMap::new());
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { name, value, .. } => {
                alpha_rename_expr(value, scopes);
                let new_name = if seen.contains(name.as_str()) {
                    *counter += 1;
                    let mut cand = format!("{}__s{}", name, *counter);
                    while seen.contains(&cand) {
                        *counter += 1;
                        cand = format!("{}__s{}", name, *counter);
                    }
                    cand
                } else {
                    name.clone()
                };
                seen.insert(new_name.clone());
                if new_name != *name {
                    scopes
                        .last_mut()
                        .unwrap()
                        .insert(name.clone(), new_name.clone());
                    *name = new_name;
                } else {
                    scopes
                        .last_mut()
                        .unwrap()
                        .insert(name.clone(), name.clone());
                }
            }
            Stmt::Assign { target, value, .. } => {
                alpha_rename_expr(value, scopes);
                match target {
                    LValue::Var(v, _) => {
                        if let Some(m) = lookup_alpha(scopes, v) {
                            *v = m;
                        }
                    }
                    LValue::Field { base, .. } => {
                        if let Some(m) = lookup_alpha(scopes, base) {
                            *base = m;
                        }
                    }
                    _ => {}
                }
            }
            Stmt::ExprStmt { expr, .. } => alpha_rename_expr(expr, scopes),
            Stmt::Return { value: Some(v), .. } => {
                alpha_rename_expr(v, scopes);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                alpha_rename_expr(cond, scopes);
                alpha_rename_block(then_blk, scopes, seen, counter);
                if let Some(eb) = else_blk {
                    alpha_rename_block(eb, scopes, seen, counter);
                }
            }
            Stmt::While { cond, body, .. } => {
                alpha_rename_expr(cond, scopes);
                alpha_rename_block(body, scopes, seen, counter);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                alpha_rename_expr(start, scopes);
                alpha_rename_expr(end, scopes);
                scopes.push(HashMap::new());
                let new_v = if seen.contains(var.as_str()) {
                    *counter += 1;
                    let mut cand = format!("{}__s{}", var, *counter);
                    while seen.contains(&cand) {
                        *counter += 1;
                        cand = format!("{}__s{}", var, *counter);
                    }
                    cand
                } else {
                    var.clone()
                };
                seen.insert(new_v.clone());
                scopes
                    .last_mut()
                    .unwrap()
                    .insert(var.clone(), new_v.clone());
                *var = new_v;
                alpha_rename_block(body, scopes, seen, counter);
                scopes.pop();
            }
            _ => {}
        }
    }
    if let Some(t) = blk.tail.as_deref_mut() {
        alpha_rename_expr(t, scopes);
    }
    scopes.pop();
}

fn default_zero_for_ty(ty: Option<&TypeExpr>, span: Span) -> Expr {
    match ty {
        Some(TypeExpr::F64) => Expr::FloatLit(0.0f64.to_bits(), span),
        Some(TypeExpr::Bool) => Expr::BoolLit(false, span),
        _ => Expr::IntLit(0, span),
    }
}

fn block_has_early_exit(blk: &Block) -> bool {
    blk.stmts.iter().any(|s| match s {
        Stmt::Return { .. } | Stmt::Fail { .. } => true,
        Stmt::If {
            then_blk, else_blk, ..
        } => block_has_early_exit(then_blk) || else_blk.as_ref().is_some_and(block_has_early_exit),
        Stmt::While { body, .. }
        | Stmt::ForRange { body, .. }
        | Stmt::ForIn { body, .. }
        | Stmt::ParFor { body, .. }
        | Stmt::Parallel { body, .. }
        | Stmt::Spawn { body, .. }
        | Stmt::Arena { body, .. } => block_has_early_exit(body),
        _ => false,
    })
}

fn infer_simple_if_expr_ty(
    e: &Expr,
    var_tys: &BTreeMap<String, TypeExpr>,
    fallback: Option<&TypeExpr>,
) -> Option<TypeExpr> {
    match e {
        Expr::FloatLit(_, _) => Some(TypeExpr::F64),
        Expr::BoolLit(_, _) => Some(TypeExpr::Bool),
        Expr::Var(n, _) => var_tys.get(n).cloned().or_else(|| fallback.cloned()),
        Expr::Unary {
            op: UnaryOp::Not, ..
        } => Some(TypeExpr::Bool),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
            ..
        } => infer_simple_if_expr_ty(expr, var_tys, fallback).or(Some(TypeExpr::I64)),
        Expr::Binary { op, lhs, rhs, .. } => match op {
            BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::And
            | BinOp::Or => Some(TypeExpr::Bool),
            _ => infer_simple_if_expr_ty(lhs, var_tys, None)
                .or_else(|| infer_simple_if_expr_ty(rhs, var_tys, None))
                .or_else(|| fallback.cloned()),
        },
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => then_blk
            .tail
            .as_deref()
            .and_then(|t| infer_simple_if_expr_ty(t, var_tys, None))
            .or_else(|| {
                else_blk
                    .tail
                    .as_deref()
                    .and_then(|t| infer_simple_if_expr_ty(t, var_tys, None))
            })
            .or_else(|| fallback.cloned()),
        _ => fallback.cloned(),
    }
}

fn hoist_if_exprs_in_expr(
    e: &mut Expr,
    out_stmts: &mut Vec<Stmt>,
    var_tys: &BTreeMap<String, TypeExpr>,
    fallback_ty: Option<&TypeExpr>,
    counter: &mut usize,
) {
    match e {
        Expr::Unary { expr, .. } | Expr::Sanitize { expr, .. } | Expr::Declassify { expr, .. } => {
            hoist_if_exprs_in_expr(expr, out_stmts, var_tys, fallback_ty, counter);
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let arith_fb = !matches!(
                op,
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
            );
            let rhs_hint = if arith_fb {
                infer_simple_if_expr_ty(rhs, var_tys, fallback_ty)
            } else {
                None
            };
            hoist_if_exprs_in_expr(lhs, out_stmts, var_tys, rhs_hint.as_ref(), counter);
            let lhs_hint = if arith_fb {
                infer_simple_if_expr_ty(lhs, var_tys, fallback_ty)
            } else {
                None
            };
            hoist_if_exprs_in_expr(rhs, out_stmts, var_tys, lhs_hint.as_ref(), counter);
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                hoist_if_exprs_in_expr(&mut a.expr, out_stmts, var_tys, None, counter);
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            hoist_if_exprs_in_expr(receiver, out_stmts, var_tys, None, counter);
            for a in args {
                hoist_if_exprs_in_expr(&mut a.expr, out_stmts, var_tys, None, counter);
            }
        }
        Expr::IfExpr { .. } => {
            if let Expr::IfExpr {
                then_blk, else_blk, ..
            } = e
            {
                if block_has_early_exit(then_blk) || block_has_early_exit(else_blk) {
                    return;
                }
            }
            let inferred = infer_simple_if_expr_ty(e, var_tys, fallback_ty);
            let taken = std::mem::replace(
                e,
                Expr::IntLit(
                    0,
                    Span {
                        line: 0,
                        col: 0,
                        start: 0,
                        end: 0,
                    },
                ),
            );
            if let Expr::IfExpr {
                mut cond,
                mut then_blk,
                mut else_blk,
                span: ispan,
            } = taken
            {
                hoist_if_exprs_in_expr(
                    &mut cond,
                    out_stmts,
                    var_tys,
                    Some(&TypeExpr::Bool),
                    counter,
                );
                let branch_ty = inferred.clone().unwrap_or(TypeExpr::U64);
                let mut then_tys = var_tys.clone();
                let mut else_tys = var_tys.clone();
                desugar_if_exprs_block(&mut then_blk, &branch_ty, &mut then_tys, counter);
                desugar_if_exprs_block(&mut else_blk, &branch_ty, &mut else_tys, counter);
                if let (Some(tt), Some(et)) = (then_blk.tail.take(), else_blk.tail.take()) {
                    *counter += 1;
                    let tmp = format!("$if_expr_{}", *counter);
                    let init_v = default_zero_for_ty(inferred.as_ref(), ispan);
                    out_stmts.push(Stmt::Let {
                        mutable: true,
                        name: tmp.clone(),
                        ty: inferred,
                        value: init_v,
                        span: ispan,
                    });
                    then_blk.stmts.push(Stmt::Assign {
                        target: LValue::Var(tmp.clone(), ispan),
                        op: AssignOp::Assign,
                        value: *tt,
                        span: ispan,
                    });
                    else_blk.stmts.push(Stmt::Assign {
                        target: LValue::Var(tmp.clone(), ispan),
                        op: AssignOp::Assign,
                        value: *et,
                        span: ispan,
                    });
                    out_stmts.push(Stmt::If {
                        cond: *cond,
                        then_blk,
                        else_blk: Some(else_blk),
                        span: ispan,
                    });
                    *e = Expr::Var(tmp, ispan);
                    return;
                }
                *e = Expr::IfExpr {
                    cond,
                    then_blk,
                    else_blk,
                    span: ispan,
                };
            }
        }
        _ => {}
    }
}

fn desugar_if_exprs_block(
    blk: &mut Block,
    tail_ty: &TypeExpr,
    var_tys: &mut BTreeMap<String, TypeExpr>,
    counter: &mut usize,
) {
    let mut new_stmts = Vec::with_capacity(blk.stmts.len());
    for mut s in std::mem::take(&mut blk.stmts) {
        match s {
            Stmt::Let {
                mutable,
                name,
                ty,
                mut value,
                span,
            } => {
                let effective_ty = ty
                    .clone()
                    .or_else(|| infer_simple_if_expr_ty(&value, var_tys, None));
                hoist_if_exprs_in_expr(
                    &mut value,
                    &mut new_stmts,
                    var_tys,
                    effective_ty.as_ref(),
                    counter,
                );
                if let Some(ref et) = effective_ty {
                    var_tys.insert(name.clone(), et.clone());
                }
                new_stmts.push(Stmt::Let {
                    mutable,
                    name,
                    ty,
                    value,
                    span,
                });
            }
            Stmt::Assign {
                target,
                op,
                mut value,
                span,
            } => {
                let target_ty = match &target {
                    LValue::Var(v, _) => var_tys.get(v).cloned(),
                    _ => None,
                };
                hoist_if_exprs_in_expr(
                    &mut value,
                    &mut new_stmts,
                    var_tys,
                    target_ty.as_ref(),
                    counter,
                );
                new_stmts.push(Stmt::Assign {
                    target,
                    op,
                    value,
                    span,
                });
            }
            Stmt::Return { mut value, span } => {
                if let Some(ref mut v) = value {
                    hoist_if_exprs_in_expr(v, &mut new_stmts, var_tys, Some(tail_ty), counter);
                }
                new_stmts.push(Stmt::Return { value, span });
            }
            Stmt::ExprStmt { mut expr, span } => {
                hoist_if_exprs_in_expr(&mut expr, &mut new_stmts, var_tys, None, counter);
                new_stmts.push(Stmt::ExprStmt { expr, span });
            }
            Stmt::If {
                mut cond,
                mut then_blk,
                mut else_blk,
                span,
            } => {
                hoist_if_exprs_in_expr(
                    &mut cond,
                    &mut new_stmts,
                    var_tys,
                    Some(&TypeExpr::Bool),
                    counter,
                );
                let mut then_tys = var_tys.clone();
                desugar_if_exprs_block(&mut then_blk, &TypeExpr::Unit, &mut then_tys, counter);
                if let Some(ref mut eb) = else_blk {
                    let mut else_tys = var_tys.clone();
                    desugar_if_exprs_block(eb, &TypeExpr::Unit, &mut else_tys, counter);
                }
                new_stmts.push(Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    span,
                });
            }
            Stmt::While { ref mut body, .. } | Stmt::ForRange { ref mut body, .. } => {
                let mut body_tys = var_tys.clone();
                desugar_if_exprs_block(body, &TypeExpr::Unit, &mut body_tys, counter);
                new_stmts.push(s);
            }
            other => new_stmts.push(other),
        }
    }
    if let Some(mut tail_box) = blk.tail.take() {
        hoist_if_exprs_in_expr(
            &mut tail_box,
            &mut new_stmts,
            var_tys,
            Some(tail_ty),
            counter,
        );
        blk.tail = Some(tail_box);
    }
    blk.stmts = new_stmts;
}

/// Build and optimize an `SsaModule` for inspection, `--emit-ssa` dumping, or unit verification.
pub fn lower_and_optimize_module(m: &Module) -> SsaModule {
    let mut m_copy = m.clone();
    let inlined = inline_small_pure_fns(&mut m_copy);

    let lowering = SsaLowering::new(&m_copy);
    let mut functions = Vec::new();
    let mut stats = SsaOptStats {
        fns_inlined: inlined,
        ..Default::default()
    };

    for item in &m_copy.items {
        if let Item::Fn(f) = item {
            if let Some(mut ssa_fn) = lowering.promoted(f) {
                stats.functions_lowered += 1;
                stats.basic_blocks_built += ssa_fn.blocks.len();
                ssa_fn.run_pipeline();
                if ssa_fn.verify_ssa().is_ok() {
                    stats.verified_fns += 1;
                }
                stats.phis_inserted += ssa_fn.stats.phis_inserted;
                stats.constants_folded += ssa_fn.stats.constants_folded;
                stats.branches_pruned += ssa_fn.stats.branches_pruned;
                stats.gvn_eliminated += ssa_fn.stats.gvn_eliminated;
                stats.licm_hoisted += ssa_fn.stats.licm_hoisted;
                stats.bounds_elided += ssa_fn.stats.bounds_elided;
                stats.dce_removed += ssa_fn.stats.dce_removed;
                functions.push(ssa_fn);
            }
        }
    }

    SsaModule {
        name: m.name.clone(),
        functions,
        stats,
    }
}

impl SsaModule {
    pub fn dump(&self) -> String {
        let mut out = format!(
            "; Axiom SSA IR (A-IR) — module `{}`\n; stats: fns={} blocks={} phis={} sccp_const={} branches_pruned={} gvn_cse={} licm_hoisted={} bounds_elided={} dce={} verified={}/{}\n\n",
            self.name,
            self.stats.functions_lowered,
            self.stats.basic_blocks_built,
            self.stats.phis_inserted,
            self.stats.constants_folded,
            self.stats.branches_pruned,
            self.stats.gvn_eliminated,
            self.stats.licm_hoisted,
            self.stats.bounds_elided,
            self.stats.dce_removed,
            self.stats.verified_fns,
            self.stats.functions_lowered,
        );
        for f in &self.functions {
            out.push_str(&f.dump());
            out.push('\n');
        }
        out
    }
}

impl SsaFn {
    pub fn dump(&self) -> String {
        let params: Vec<String> = self
            .params
            .iter()
            .map(|(n, t, id)| format!("%v{}: {} ({})", id, t.display(), n))
            .collect();
        let mut s = format!(
            "fn @{}({}) -> {} {{\n",
            self.name,
            params.join(", "),
            self.ret_ty.display()
        );
        for bb in &self.blocks {
            if bb.id != self.entry && bb.preds.is_empty() {
                continue;
            }
            let preds: Vec<String> = bb.preds.iter().map(|p| format!("bb{}", p)).collect();
            let idom_s = self
                .idom
                .get(bb.id)
                .and_then(|d| *d)
                .map(|d| format!(" idom=bb{}", d))
                .unwrap_or_default();
            s.push_str(&format!(
                "  bb{} ({}):  ; preds=[{}]{}\n",
                bb.id,
                bb.label,
                preds.join(", "),
                idom_s
            ));
            for phi in &bb.phis {
                let inc: Vec<String> = phi
                    .incoming
                    .iter()
                    .map(|(b, v)| format!("[bb{}: %v{}]", b, v))
                    .collect();
                s.push_str(&format!(
                    "    %v{} = phi {} {} ; var `{}`\n",
                    phi.id,
                    phi.ty.display(),
                    inc.join(", "),
                    phi.var_name
                ));
            }
            for inst in &bb.insts {
                s.push_str(&format!(
                    "    %v{} = {} : {}\n",
                    inst.id,
                    format_ssa_op(&inst.op),
                    inst.ty.display()
                ));
            }
            match &bb.term {
                Terminator::Jump(t) => s.push_str(&format!("    jmp bb{}\n", t)),
                Terminator::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } => s.push_str(&format!(
                    "    br %v{}, bb{}, bb{}\n",
                    cond, then_bb, else_bb
                )),
                Terminator::Return(Some(v)) => s.push_str(&format!("    ret %v{}\n", v)),
                Terminator::Return(None) => s.push_str("    ret void\n"),
                Terminator::Unreachable => s.push_str("    unreachable\n"),
            }
        }
        s.push_str("}\n");
        s
    }
}

fn format_ssa_op(op: &SsaOp) -> String {
    match op {
        SsaOp::Param(i, n) => format!("param #{} ({})", i, n),
        SsaOp::ConstInt(c) => format!("const.int {}", c),
        SsaOp::ConstFloat(f) => format!("const.f64 {}", f),
        SsaOp::ConstBool(b) => format!("const.bool {}", b),
        SsaOp::ConstStr(s) => format!("const.str {:?}", s),
        SsaOp::Copy(v) => format!("copy %v{}", v),
        SsaOp::BinOp { op, lhs, rhs } => format!("{:?} %v{}, %v{}", op, lhs, rhs),
        SsaOp::UnaryOp { op, val } => format!("{:?} %v{}", op, val),
        SsaOp::RuntimeCall { callee, args } => {
            let args = args
                .iter()
                .map(|(_, v)| format!("%v{v}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("runtime.call @{callee}({args})")
        }
        SsaOp::Call { callee, args, pure } => {
            let a: Vec<String> = args.iter().map(|(_, v)| format!("%v{}", v)).collect();
            format!(
                "call{} @{}({})",
                if *pure { ".pure" } else { "" },
                callee,
                a.join(", ")
            )
        }
        SsaOp::MethodCall {
            receiver_val,
            receiver_name,
            method,
            args,
            ..
        } => {
            let a: Vec<String> = args.iter().map(|(_, v)| format!("%v{}", v)).collect();
            match receiver_val {
                Some(rv) => format!("mcall %v{}.{}({})", rv, method, a.join(", ")),
                None => format!("mcall {}.{}({})", receiver_name, method, a.join(", ")),
            }
        }
        SsaOp::VecGet {
            vec_val,
            idx,
            unchecked,
            ..
        } => format!(
            "vec.get{} %v{}[%v{}]",
            if *unchecked { ".unchecked" } else { "" },
            vec_val,
            idx
        ),
        SsaOp::VecSet {
            vec_val,
            idx,
            val,
            unchecked,
            ..
        } => format!(
            "vec.set{} %v{}[%v{}] = %v{}",
            if *unchecked { ".unchecked" } else { "" },
            vec_val,
            idx,
            val
        ),
        SsaOp::VecLen { vec_val, .. } => format!("vec.len %v{}", vec_val),
        SsaOp::Select {
            cond,
            then_val,
            else_val,
        } => format!("select %v{}, %v{}, %v{}", cond, then_val, else_val),
        SsaOp::Crc32Byte { val } => format!("crc32.byte %v{}", val),
        SsaOp::LoadVar(n) => format!("load ${}", n),
        SsaOp::StoreVar(n, v) => format!("store ${}, %v{}", n, v),
        other => format!("{:?}", other),
    }
}

// ============================================================================
// ELIGIBILITY CHECK & CFG BUILDER
// ============================================================================

struct FnSigInfo {
    ret_ty: SsaType,
    is_pure: bool,
}

/// Whether calls to the named function are pure.
type PureFns<'p, 'a> = &'p mut dyn FnMut(&'a str) -> bool;

fn expr_is_pure_for_dce<'a>(e: &'a Expr, pure_fns: PureFns<'_, 'a>) -> bool {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::UnitLit(_)
        | Expr::Var(_, _)
        | Expr::Hole { .. } => true,
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => expr_is_pure_for_dce(expr, pure_fns),
        Expr::Binary { lhs, rhs, .. } => {
            expr_is_pure_for_dce(lhs, pure_fns) && expr_is_pure_for_dce(rhs, pure_fns)
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => fields
            .iter()
            .all(|(_, v)| expr_is_pure_for_dce(v, pure_fns)),
        Expr::Call { callee, args, .. } => {
            pure_fns(callee)
                && args
                    .iter()
                    .all(|a| a.mode == ParamMode::Read && expr_is_pure_for_dce(&a.expr, pure_fns))
        }
        Expr::MethodCall { receiver, args, .. } => {
            receiver == "Math"
                && args
                    .iter()
                    .all(|a| a.mode == ParamMode::Read && expr_is_pure_for_dce(&a.expr, pure_fns))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_is_pure_for_dce(cond, pure_fns)
                && block_is_pure_for_dce(then_blk, pure_fns)
                && block_is_pure_for_dce(else_blk, pure_fns)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_is_pure_for_dce(scrutinee, pure_fns)
                && arms.iter().all(|a| {
                    a.guard
                        .as_ref()
                        .is_none_or(|g| expr_is_pure_for_dce(g, pure_fns))
                        && expr_is_pure_for_dce(&a.body, pure_fns)
                })
        }
        _ => false,
    }
}

fn block_is_pure_for_dce<'a>(blk: &'a Block, pure_fns: PureFns<'_, 'a>) -> bool {
    for s in &blk.stmts {
        let ok = match s {
            Stmt::Let { value, .. } => expr_is_pure_for_dce(value, pure_fns),
            Stmt::Assign { target, value, .. } => {
                matches!(target, LValue::Var(_, _) | LValue::Field { .. })
                    && expr_is_pure_for_dce(value, pure_fns)
            }
            Stmt::Return { value, .. } => value
                .as_ref()
                .is_none_or(|v| expr_is_pure_for_dce(v, pure_fns)),
            Stmt::ExprStmt { expr, .. } => expr_is_pure_for_dce(expr, pure_fns),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                expr_is_pure_for_dce(cond, pure_fns)
                    && block_is_pure_for_dce(then_blk, pure_fns)
                    && else_blk
                        .as_ref()
                        .is_none_or(|eb| block_is_pure_for_dce(eb, pure_fns))
            }
            Stmt::While { cond, body, .. } => {
                expr_is_pure_for_dce(cond, pure_fns) && block_is_pure_for_dce(body, pure_fns)
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                expr_is_pure_for_dce(start, pure_fns)
                    && expr_is_pure_for_dce(end, pure_fns)
                    && block_is_pure_for_dce(body, pure_fns)
            }
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    blk.tail
        .as_deref()
        .is_none_or(|t| expr_is_pure_for_dce(t, pure_fns))
}

/// Functions that are genuinely side-effect-free for SSA DCE:
/// excludes destructors, drop glue, extern calls, runtime/handle calls, and mut/take params.
///
/// Every body is checked once against the candidate set. A candidate that fails then makes
/// its callers impure through a worklist, so a long call chain stays linear.
fn compute_pure_fns(m: &Module) -> HashSet<&str> {
    let candidates: HashMap<&str, &FnDef> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) if f.type_params.is_empty() => Some(f),
            _ => None,
        })
        .filter(|f| {
            let is_drop = f.name.ends_with("__drop") || f.name.starts_with("__ax_drop_glue_");
            let has_mut_take_or_handle = f.params.iter().any(|p| {
                p.mode != ParamMode::Read
                    || matches!(
                        &p.ty,
                        TypeExpr::Named(n)
                            if normalize::is_map(n)
                                || matches!(n.as_str(), "Ptr" | "Ctx" | "Tensor")
                                || n.starts_with("Channel")
                    )
            });
            !is_drop && f.uses.is_empty() && f.fails.is_empty() && !has_mut_take_or_handle
        })
        .map(|f| (f.name.as_str(), f))
        .collect();
    let mut pure: HashSet<&str> = candidates.keys().copied().collect();
    let mut callers: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut impure: Vec<&str> = Vec::new();
    for (&name, f) in &candidates {
        let mut callees = Vec::new();
        let body_ok = block_is_pure_for_dce(&f.body, &mut |callee| {
            callees.push(callee);
            candidates.contains_key(callee)
        });
        if !body_ok {
            impure.push(name);
            continue;
        }
        for callee in callees {
            callers.entry(callee).or_default().push(name);
        }
    }
    while let Some(name) = impure.pop() {
        if pure.remove(name) {
            impure.extend(callers.get(name).into_iter().flatten());
        }
    }
    pure
}

fn collect_fn_sigs(m: &Module) -> BTreeMap<String, FnSigInfo> {
    let pure_fns = compute_pure_fns(m);
    let mut map = BTreeMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if f.type_params.is_empty() {
                map.insert(
                    f.name.clone(),
                    FnSigInfo {
                        ret_ty: SsaType::from_type_expr(&f.ret_ty),
                        is_pure: pure_fns.contains(f.name.as_str()),
                    },
                );
            }
        }
    }
    map
}

fn is_scalar_or_vec_ty(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Unit => true,
        TypeExpr::Named(n) => matches!(n.as_str(), "Vec" | "Vec<f64>"),
        _ => false,
    }
}

fn is_fn_ssa_eligible(f: &FnDef) -> bool {
    eligible_with_params(f, is_scalar_or_vec_ty)
}

fn eligible_with_params(f: &FnDef, allowed: impl Fn(&TypeExpr) -> bool) -> bool {
    if !is_scalar_or_vec_ty(&f.ret_ty) {
        return false;
    }
    if f.params
        .iter()
        .any(|p| !allowed(&p.ty) || p.mode != ParamMode::Read)
    {
        return false;
    }
    if f.name.starts_with("__ax_spawn_worker_") {
        return false;
    }
    block_is_ssa_eligible(&f.body)
}

fn block_is_ssa_eligible(b: &Block) -> bool {
    for s in &b.stmts {
        match s {
            Stmt::Let { ty, value, .. } => {
                if let Some(t) = ty {
                    if !is_scalar_or_vec_ty(t) {
                        return false;
                    }
                }
                if !expr_is_ssa_eligible(value) {
                    return false;
                }
            }
            Stmt::Assign { target, value, .. } => {
                if !matches!(target, LValue::Var(_, _)) {
                    return false;
                }
                if !expr_is_ssa_eligible(value) {
                    return false;
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                if !expr_is_ssa_eligible(cond) || !block_is_ssa_eligible(then_blk) {
                    return false;
                }
                if let Some(eb) = else_blk {
                    if !block_is_ssa_eligible(eb) {
                        return false;
                    }
                }
            }
            Stmt::While {
                cond,
                body,
                invariants,
                decreases,
                ..
            } => {
                if !invariants.is_empty() || decreases.is_some() {
                    return false;
                }
                if !expr_is_ssa_eligible(cond) || !block_is_ssa_eligible(body) {
                    return false;
                }
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                if !expr_is_ssa_eligible(start)
                    || !expr_is_ssa_eligible(end)
                    || !block_is_ssa_eligible(body)
                {
                    return false;
                }
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    if !expr_is_ssa_eligible(v) {
                        return false;
                    }
                }
            }
            Stmt::ExprStmt { expr, .. } => {
                if !expr_is_ssa_eligible(expr) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    b.tail.as_deref().is_none_or(expr_is_ssa_eligible)
}

fn expr_is_ssa_eligible(e: &Expr) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::Var(_, _) => true,
        Expr::Unary { expr, .. } => expr_is_ssa_eligible(expr),
        Expr::Binary { lhs, rhs, .. } => expr_is_ssa_eligible(lhs) && expr_is_ssa_eligible(rhs),
        Expr::Call { args, .. } => args
            .iter()
            .all(|a| a.mode == ParamMode::Read && expr_is_ssa_eligible(&a.expr)),
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if matches!(
                receiver.as_str(),
                "Console"
                    | "Gpu"
                    | "Tensor"
                    | "Net"
                    | "Fs"
                    | "Str"
                    | "Time"
                    | "Map"
                    | "StrMap"
                    | "Channel"
                    | "Arena"
                    | "Mem"
                    | "Ctx"
                    | "Task"
            ) || receiver.starts_with("Map<")
                || receiver.starts_with("Channel<")
                || receiver.starts_with("Vec<")
            {
                return false;
            }
            if receiver == "Vec" && !matches!(method.as_str(), "new" | "new_f64") {
                return false;
            }
            if !matches!(
                method.as_str(),
                "new"
                    | "new_f64"
                    | "push"
                    | "pop"
                    | "get"
                    | "get_unchecked"
                    | "set"
                    | "set_unchecked"
                    | "len"
                    | "sum"
                    | "__drop"
            ) {
                return false;
            }
            args.iter()
                .all(|a| a.mode == ParamMode::Read && expr_is_ssa_eligible(&a.expr))
        }
        _ => false,
    }
}

struct CfgBuilder<'a> {
    blocks: Vec<BasicBlock>,
    cur_bb: BlockId,
    next_val: ValueId,
    var_types: BTreeMap<String, SsaType>,
    fn_sigs: &'a BTreeMap<String, FnSigInfo>,
    has_early_return: bool,
    shadow_seen: BTreeSet<String>,
    ok: bool,
}

impl<'a> CfgBuilder<'a> {
    fn new_block(&mut self, label: &str) -> BlockId {
        let id = self.blocks.len();
        self.blocks.push(BasicBlock {
            id,
            label: label.to_string(),
            phis: Vec::new(),
            insts: Vec::new(),
            term: Terminator::Unreachable,
            preds: Vec::new(),
            succs: Vec::new(),
        });
        id
    }

    fn emit(&mut self, ty: SsaType, op: SsaOp, span: Span) -> ValueId {
        let id = self.next_val;
        self.next_val += 1;
        self.blocks[self.cur_bb]
            .insts
            .push(SsaInst { id, ty, op, span });
        id
    }

    fn is_terminated(&self, bb: BlockId) -> bool {
        !matches!(self.blocks[bb].term, Terminator::Unreachable)
    }

    fn set_term(&mut self, bb: BlockId, term: Terminator) {
        self.blocks[bb].term = term;
    }

    fn lower_block(&mut self, blk: &Block) -> (Region, Option<ValueId>) {
        let mut regions: Vec<Region> = Vec::new();
        regions.push(Region::Block(self.cur_bb));

        for stmt in &blk.stmts {
            if self.is_terminated(self.cur_bb) {
                break;
            }
            match stmt {
                Stmt::Let {
                    name,
                    ty,
                    value,
                    span,
                    ..
                } => {
                    // Reject variable shadowing within the same function for clean 1-to-1 SSA vars
                    if !self.shadow_seen.insert(name.clone()) {
                        self.ok = false;
                        return (Region::Seq(regions), None);
                    }
                    let decl_ty = ty.as_ref().map(SsaType::from_type_expr);
                    let (val, vty) = match (&decl_ty, value) {
                        (Some(SsaType::I64), Expr::IntLit(n, ispan)) => (
                            self.emit(SsaType::I64, SsaOp::ConstInt(*n), *ispan),
                            SsaType::I64,
                        ),
                        _ => self.lower_expr(value),
                    };
                    let final_ty = decl_ty.unwrap_or(vty.clone());
                    // Cross-signedness or int/float coercions need explicit `SsaOp::Coerce` in Full-SSA
                    if final_ty != vty
                        && matches!(
                            (&vty, &final_ty),
                            (SsaType::U64, SsaType::I64)
                                | (SsaType::I64, SsaType::U64)
                                | (SsaType::F64, SsaType::U64 | SsaType::I64)
                                | (SsaType::U64 | SsaType::I64, SsaType::F64)
                        )
                    {
                        self.ok = false;
                        return (Region::Seq(regions), None);
                    }
                    self.var_types.insert(name.clone(), final_ty.clone());
                    self.emit(SsaType::Unit, SsaOp::StoreVar(name.clone(), val), *span);
                }
                Stmt::Assign {
                    target: LValue::Var(name, tspan),
                    op,
                    value,
                    span,
                } => {
                    let vty = self.var_types.get(name).cloned().unwrap_or(SsaType::U64);
                    let (rhs, rhs_ty) = match (&vty, value) {
                        (SsaType::I64, Expr::IntLit(n, ispan)) => (
                            self.emit(SsaType::I64, SsaOp::ConstInt(*n), *ispan),
                            SsaType::I64,
                        ),
                        _ => self.lower_expr(value),
                    };
                    if (vty == SsaType::F64) != (rhs_ty == SsaType::F64)
                        || (vty == SsaType::U64 && rhs_ty == SsaType::I64)
                        || (*op == AssignOp::Assign
                            && vty == SsaType::I64
                            && rhs_ty == SsaType::U64)
                    {
                        self.ok = false;
                    }
                    let final_val = match op {
                        AssignOp::Assign => rhs,
                        AssignOp::AddAssign | AssignOp::SubAssign => {
                            let cur = self.emit(vty.clone(), SsaOp::LoadVar(name.clone()), *tspan);
                            let bop = match op {
                                AssignOp::AddAssign => BinOp::Add,
                                AssignOp::SubAssign => BinOp::Sub,
                                AssignOp::Assign => unreachable!(),
                            };
                            self.emit(
                                vty.clone(),
                                SsaOp::BinOp {
                                    op: bop,
                                    lhs: cur,
                                    rhs,
                                },
                                *span,
                            )
                        }
                    };
                    self.emit(
                        SsaType::Unit,
                        SsaOp::StoreVar(name.clone(), final_val),
                        *span,
                    );
                }
                Stmt::ExprStmt { expr, .. } => {
                    let _ = self.lower_expr(expr);
                }
                Stmt::Return { value, .. } => {
                    self.has_early_return = true;
                    let rv = value.as_ref().map(|e| self.lower_expr(e).0);
                    let cur = self.cur_bb;
                    self.set_term(cur, Terminator::Return(rv));
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    let (cval, _) = self.lower_expr(cond);
                    let cond_bb = self.cur_bb;
                    let then_entry = self.new_block("if_then");
                    let else_entry = self.new_block("if_else");
                    let merge_bb = self.new_block("if_merge");
                    self.set_term(
                        cond_bb,
                        Terminator::Branch {
                            cond: cval,
                            then_bb: then_entry,
                            else_bb: else_entry,
                        },
                    );

                    self.cur_bb = then_entry;
                    let (then_region, _) = self.lower_block(then_blk);
                    let then_exit = self.cur_bb;
                    if !self.is_terminated(then_exit) {
                        self.set_term(then_exit, Terminator::Jump(merge_bb));
                    }

                    self.cur_bb = else_entry;
                    let else_region = if let Some(eb) = else_blk {
                        let (er, _) = self.lower_block(eb);
                        er
                    } else {
                        Region::Block(else_entry)
                    };
                    let else_exit = self.cur_bb;
                    if !self.is_terminated(else_exit) {
                        self.set_term(else_exit, Terminator::Jump(merge_bb));
                    }

                    regions.push(Region::If {
                        cond_bb,
                        then_entry,
                        then_region: Box::new(then_region),
                        then_exit,
                        else_entry,
                        else_region: Box::new(else_region),
                        else_exit,
                        merge_bb,
                    });
                    self.cur_bb = merge_bb;
                    regions.push(Region::Block(merge_bb));
                }
                Stmt::While { cond, body, .. } => {
                    let preheader_bb = self.cur_bb;
                    let header_bb = self.new_block("while_hdr");
                    let body_bb = self.new_block("while_body");
                    let exit_bb = self.new_block("while_exit");
                    self.set_term(preheader_bb, Terminator::Jump(header_bb));

                    self.cur_bb = header_bb;
                    let (cval, _) = self.lower_expr(cond);
                    self.set_term(
                        header_bb,
                        Terminator::Branch {
                            cond: cval,
                            then_bb: body_bb,
                            else_bb: exit_bb,
                        },
                    );

                    self.cur_bb = body_bb;
                    let (body_region, _) = self.lower_block(body);
                    let latch_bb = self.cur_bb;
                    if !self.is_terminated(latch_bb) {
                        self.set_term(latch_bb, Terminator::Jump(header_bb));
                    }

                    regions.push(Region::While {
                        preheader_bb,
                        header_bb,
                        body_region: Box::new(body_region),
                        latch_bb,
                    });
                    self.cur_bb = exit_bb;
                    regions.push(Region::Block(exit_bb));
                }
                Stmt::ForRange {
                    var,
                    start,
                    end,
                    body,
                    span,
                } => {
                    if !self.shadow_seen.insert(var.clone()) {
                        self.ok = false;
                        return (Region::Seq(regions), None);
                    }
                    let (start_val, _) = self.lower_expr(start);
                    let (end_val, _) = self.lower_expr(end);
                    self.var_types.insert(var.clone(), SsaType::U64);
                    self.emit(
                        SsaType::Unit,
                        SsaOp::StoreVar(var.clone(), start_val),
                        *span,
                    );

                    let preheader_bb = self.cur_bb;
                    let header_bb = self.new_block("for_hdr");
                    let body_bb = self.new_block("for_body");
                    let exit_bb = self.new_block("for_exit");
                    self.set_term(preheader_bb, Terminator::Jump(header_bb));

                    self.cur_bb = header_bb;
                    let iv_load = self.emit(SsaType::U64, SsaOp::LoadVar(var.clone()), *span);
                    let cond = self.emit(
                        SsaType::Bool,
                        SsaOp::BinOp {
                            op: BinOp::Lt,
                            lhs: iv_load,
                            rhs: end_val,
                        },
                        *span,
                    );
                    self.set_term(
                        header_bb,
                        Terminator::Branch {
                            cond,
                            then_bb: body_bb,
                            else_bb: exit_bb,
                        },
                    );

                    self.cur_bb = body_bb;
                    let (body_region, _) = self.lower_block(body);
                    let latch_bb = self.cur_bb;
                    if !self.is_terminated(latch_bb) {
                        let cur_iv = self.emit(SsaType::U64, SsaOp::LoadVar(var.clone()), *span);
                        let one = self.emit(SsaType::U64, SsaOp::ConstInt(1), *span);
                        let next_iv = self.emit(
                            SsaType::U64,
                            SsaOp::BinOp {
                                op: BinOp::Add,
                                lhs: cur_iv,
                                rhs: one,
                            },
                            *span,
                        );
                        self.emit(SsaType::Unit, SsaOp::StoreVar(var.clone(), next_iv), *span);
                        self.set_term(latch_bb, Terminator::Jump(header_bb));
                    }

                    regions.push(Region::ForRange {
                        var: var.clone(),
                        preheader_bb,
                        start_val,
                        end_val,
                        header_bb,
                        iv_phi_id: iv_load,
                        body_region: Box::new(body_region),
                        latch_bb,
                    });
                    self.cur_bb = exit_bb;
                    regions.push(Region::Block(exit_bb));
                }
                _ => {
                    self.ok = false;
                    return (Region::Seq(regions), None);
                }
            }
        }

        let tail_val = if !self.is_terminated(self.cur_bb) {
            blk.tail.as_deref().map(|t| self.lower_expr(t).0)
        } else {
            None
        };
        (Region::Seq(regions), tail_val)
    }

    fn lower_expr(&mut self, e: &Expr) -> (ValueId, SsaType) {
        match e {
            Expr::IntLit(v, sp) => {
                let ty = if *v < 0 { SsaType::I64 } else { SsaType::U64 };
                (self.emit(ty.clone(), SsaOp::ConstInt(*v), *sp), ty)
            }
            Expr::FloatLit(v, sp) => (
                self.emit(SsaType::F64, SsaOp::ConstFloat(f64::from_bits(*v)), *sp),
                SsaType::F64,
            ),
            Expr::BoolLit(b, sp) => (
                self.emit(SsaType::Bool, SsaOp::ConstBool(*b), *sp),
                SsaType::Bool,
            ),
            Expr::StrLit(s, sp) => (
                self.emit(SsaType::Str, SsaOp::ConstStr(s.clone()), *sp),
                SsaType::Str,
            ),
            Expr::Var(n, sp) => {
                let ty = self.var_types.get(n).cloned().unwrap_or(SsaType::U64);
                (self.emit(ty.clone(), SsaOp::LoadVar(n.clone()), *sp), ty)
            }
            Expr::Unary { op, expr, span } => {
                let (v, vty) = self.lower_expr(expr);
                let ty = match op {
                    UnaryOp::Not => SsaType::Bool,
                    UnaryOp::Neg => {
                        if vty == SsaType::F64 {
                            SsaType::F64
                        } else {
                            SsaType::I64
                        }
                    }
                };
                (
                    self.emit(ty.clone(), SsaOp::UnaryOp { op: *op, val: v }, *span),
                    ty,
                )
            }
            Expr::Binary { op, lhs, rhs, span } => {
                let (mut l, mut lty) = self.lower_expr(lhs);
                let (mut r, mut rty) = self.lower_expr(rhs);
                // Untyped integer literals inherit `i64` when paired with an `i64` operand.
                if lty == SsaType::I64
                    && matches!(rhs.as_ref(), Expr::IntLit(..))
                    && rty == SsaType::U64
                {
                    if let Expr::IntLit(n, ispan) = rhs.as_ref() {
                        r = self.emit(SsaType::I64, SsaOp::ConstInt(*n), *ispan);
                        rty = SsaType::I64;
                    }
                } else if rty == SsaType::I64
                    && matches!(lhs.as_ref(), Expr::IntLit(..))
                    && lty == SsaType::U64
                {
                    if let Expr::IntLit(n, ispan) = lhs.as_ref() {
                        l = self.emit(SsaType::I64, SsaOp::ConstInt(*n), *ispan);
                        lty = SsaType::I64;
                    }
                }
                // Bail out on mixed integer/float or mixed signed/unsigned variable operations
                // so Full-SSA emits exact coercions and signed comparisons.
                if (lty == SsaType::F64) != (rty == SsaType::F64)
                    || matches!(
                        (&lty, &rty),
                        (SsaType::U64, SsaType::I64) | (SsaType::I64, SsaType::U64)
                    )
                {
                    self.ok = false;
                }
                let ty = match op {
                    BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
                    | BinOp::And
                    | BinOp::Or => SsaType::Bool,
                    _ => {
                        if lty == SsaType::F64 || rty == SsaType::F64 {
                            SsaType::F64
                        } else if lty == SsaType::I64 || rty == SsaType::I64 {
                            SsaType::I64
                        } else {
                            SsaType::U64
                        }
                    }
                };
                (
                    self.emit(
                        ty.clone(),
                        SsaOp::BinOp {
                            op: *op,
                            lhs: l,
                            rhs: r,
                        },
                        *span,
                    ),
                    ty,
                )
            }
            Expr::Call { callee, args, span } => {
                let lowered_args: Vec<(ParamMode, ValueId)> = args
                    .iter()
                    .map(|a| (a.mode, self.lower_expr(&a.expr).0))
                    .collect();
                let runtime = callee.strip_prefix("runtime.");
                let (ret_ty, pure) = match runtime {
                    Some(sym) => (normalize::runtime_ret_ty(sym), false),
                    None => self
                        .fn_sigs
                        .get(callee)
                        .map(|s| (s.ret_ty.clone(), s.is_pure))
                        .unwrap_or((SsaType::U64, false)),
                };
                (
                    self.emit(
                        ret_ty.clone(),
                        if let Some(sym) = runtime {
                            SsaOp::RuntimeCall {
                                callee: sym.into(),
                                args: lowered_args,
                            }
                        } else {
                            SsaOp::Call {
                                callee: callee.clone(),
                                args: lowered_args,
                                pure,
                            }
                        },
                        *span,
                    ),
                    ret_ty,
                )
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => {
                if receiver == "Vec" {
                    let ret_ty = match method.as_str() {
                        "new_f64" => SsaType::Ptr("Vec<f64>".into()),
                        _ => SsaType::Ptr("Vec".into()),
                    };
                    let lowered_args: Vec<(ParamMode, ValueId)> = args
                        .iter()
                        .map(|a| (a.mode, self.lower_expr(&a.expr).0))
                        .collect();
                    return (
                        self.emit(
                            ret_ty.clone(),
                            SsaOp::MethodCall {
                                receiver_val: None,
                                receiver_name: receiver.clone(),
                                method: method.clone(),
                                args: lowered_args,
                                pure: false,
                            },
                            *span,
                        ),
                        ret_ty,
                    );
                }
                let rty = self
                    .var_types
                    .get(receiver)
                    .cloned()
                    .unwrap_or(SsaType::Ptr("Vec".into()));
                let elem_ty = match &rty {
                    SsaType::Ptr(n) if n == "Vec<f64>" => SsaType::F64,
                    _ => SsaType::U64,
                };
                let vec_val = self.emit(rty.clone(), SsaOp::LoadVar(receiver.clone()), *span);
                match method.as_str() {
                    "get" | "get_unchecked" if args.len() == 1 => {
                        let (idx, idx_ty) = self.lower_expr(&args[0].expr);
                        if !matches!(idx_ty, SsaType::U64 | SsaType::I64) {
                            self.ok = false;
                        }
                        let id = self.emit(
                            elem_ty.clone(),
                            SsaOp::VecGet {
                                vec_name: receiver.clone(),
                                vec_val,
                                idx,
                                unchecked: method == "get_unchecked",
                            },
                            *span,
                        );
                        (id, elem_ty)
                    }
                    "set" | "set_unchecked" if args.len() == 2 => {
                        let (idx, idx_ty) = self.lower_expr(&args[0].expr);
                        let (val, val_ty) = self.lower_expr(&args[1].expr);
                        if !matches!(idx_ty, SsaType::U64 | SsaType::I64) || val_ty != elem_ty {
                            self.ok = false;
                        }
                        let id = self.emit(
                            SsaType::Unit,
                            SsaOp::VecSet {
                                vec_name: receiver.clone(),
                                vec_val,
                                idx,
                                val,
                                unchecked: method == "set_unchecked",
                            },
                            *span,
                        );
                        (id, SsaType::Unit)
                    }
                    "len" if args.is_empty() => {
                        let id = self.emit(
                            SsaType::U64,
                            SsaOp::VecLen {
                                vec_name: receiver.clone(),
                                vec_val,
                            },
                            *span,
                        );
                        (id, SsaType::U64)
                    }
                    _ => {
                        let mut lowered_args = Vec::with_capacity(args.len());
                        for a in args {
                            let (v, ty) = self.lower_expr(&a.expr);
                            if method == "push" && ty != elem_ty {
                                self.ok = false;
                            }
                            lowered_args.push((a.mode, v));
                        }
                        let ret_ty = match method.as_str() {
                            "sum" => elem_ty,
                            "pop" => elem_ty,
                            _ => SsaType::Unit,
                        };
                        let id = self.emit(
                            ret_ty.clone(),
                            SsaOp::MethodCall {
                                receiver_val: Some(vec_val),
                                receiver_name: receiver.clone(),
                                method: method.clone(),
                                args: lowered_args,
                                pure: false,
                            },
                            *span,
                        );
                        (id, ret_ty)
                    }
                }
            }
            _ => {
                self.ok = false;
                (
                    self.emit(SsaType::U64, SsaOp::ConstInt(0), e.span()),
                    SsaType::U64,
                )
            }
        }
    }
}

fn build_ssa_fn(f: &FnDef, fn_sigs: &BTreeMap<String, FnSigInfo>) -> Option<SsaFn> {
    let mut b = CfgBuilder {
        blocks: Vec::new(),
        cur_bb: 0,
        next_val: 0,
        var_types: BTreeMap::new(),
        fn_sigs,
        has_early_return: false,
        shadow_seen: BTreeSet::new(),
        ok: true,
    };
    let entry = b.new_block("entry");
    b.cur_bb = entry;

    let mut params = Vec::with_capacity(f.params.len());
    for (idx, p) in f.params.iter().enumerate() {
        let sty = SsaType::from_type_expr(&p.ty);
        b.shadow_seen.insert(p.name.clone());
        b.var_types.insert(p.name.clone(), sty.clone());
        let pid = b.emit(sty.clone(), SsaOp::Param(idx, p.name.clone()), p.span);
        b.emit(SsaType::Unit, SsaOp::StoreVar(p.name.clone(), pid), p.span);
        params.push((p.name.clone(), sty, pid));
    }

    let (region, tail_val) = b.lower_block(&f.body);
    if !b.ok {
        return None;
    }
    let last_bb = b.cur_bb;
    if !b.is_terminated(last_bb) {
        b.set_term(last_bb, Terminator::Return(tail_val));
    }

    let mut ssa = SsaFn {
        name: f.name.clone(),
        params,
        ret_ty: SsaType::from_type_expr(&f.ret_ty),
        blocks: b.blocks,
        entry,
        next_val: b.next_val,
        idom: Vec::new(),
        dom_children: Vec::new(),
        dom_frontiers: Vec::new(),
        region,
        stats: SsaOptStats::default(),
        modified: false,
        has_early_return: b.has_early_return,
        var_types: b.var_types,
        is_full_ssa: false,
        param_modes: f.params.iter().map(|p| p.mode).collect(),
        proven_ops: BTreeSet::new(),
        worker_kind: None,
    };
    ssa.rebuild_cfg_edges();
    ssa.compute_dominators();
    ssa.compute_dominance_frontiers();
    ssa.promote_to_minimal_ssa();
    Some(ssa)
}

// ============================================================================
// DOMINATORS, DOMINANCE FRONTIERS & CYTRON MINIMAL SSA (`mem2reg`)
// ============================================================================

impl SsaFn {
    fn rebuild_cfg_edges(&mut self) {
        for bb in &mut self.blocks {
            bb.preds.clear();
            bb.succs.clear();
        }
        let n = self.blocks.len();
        for bb in &mut self.blocks {
            let succs: Vec<BlockId> = match bb.term {
                Terminator::Jump(t) => vec![t],
                Terminator::Branch {
                    then_bb, else_bb, ..
                } => {
                    if then_bb == else_bb {
                        vec![then_bb]
                    } else {
                        vec![then_bb, else_bb]
                    }
                }
                Terminator::Return(_) | Terminator::Unreachable => Vec::new(),
            };
            bb.succs = succs;
        }
        // Only link predecessors from blocks reachable from `entry` (prunes dead branches cleanly!)
        let reachable: BTreeSet<BlockId> = self.compute_rpo().into_iter().collect();
        for id in 0..n {
            if !reachable.contains(&id) {
                self.blocks[id].succs.clear();
                continue;
            }
            let succs = self.blocks[id].succs.clone();
            for s in succs {
                if !self.blocks[s].preds.contains(&id) {
                    self.blocks[s].preds.push(id);
                }
            }
        }
    }

    pub fn compute_rpo(&self) -> Vec<BlockId> {
        let mut visited = vec![false; self.blocks.len()];
        let mut post = Vec::with_capacity(self.blocks.len());
        fn dfs(bb: BlockId, blocks: &[BasicBlock], visited: &mut [bool], post: &mut Vec<BlockId>) {
            if visited[bb] {
                return;
            }
            visited[bb] = true;
            for &s in &blocks[bb].succs {
                dfs(s, blocks, visited, post);
            }
            post.push(bb);
        }
        dfs(self.entry, &self.blocks, &mut visited, &mut post);
        post.reverse();
        post
    }

    /// Cooper–Harvey–Kennedy iterative dominator tree algorithm.
    fn compute_dominators(&mut self) {
        let n = self.blocks.len();
        let rpo = self.compute_rpo();
        let mut rpo_num = vec![usize::MAX; n];
        for (pos, &bb) in rpo.iter().enumerate() {
            rpo_num[bb] = pos;
        }
        let mut idom: Vec<Option<BlockId>> = vec![None; n];
        idom[self.entry] = Some(self.entry);

        let intersect = |mut b1: BlockId, mut b2: BlockId, idom: &[Option<BlockId>]| -> BlockId {
            while b1 != b2 {
                while rpo_num[b1] > rpo_num[b2] {
                    b1 = idom[b1].unwrap_or(self.entry);
                }
                while rpo_num[b2] > rpo_num[b1] {
                    b2 = idom[b2].unwrap_or(self.entry);
                }
            }
            b1
        };

        let mut changed = true;
        while changed {
            changed = false;
            for &b in &rpo {
                if b == self.entry {
                    continue;
                }
                let mut new_idom: Option<BlockId> = None;
                for &p in &self.blocks[b].preds {
                    if idom[p].is_some() {
                        new_idom = Some(match new_idom {
                            None => p,
                            Some(cur) => intersect(p, cur, &idom),
                        });
                    }
                }
                if new_idom != idom[b] {
                    idom[b] = new_idom;
                    changed = true;
                }
            }
        }

        let mut dom_children = vec![Vec::new(); n];
        for (b, d) in idom.iter().enumerate() {
            if b != self.entry {
                if let Some(p) = *d {
                    dom_children[p].push(b);
                }
            }
        }
        self.idom = idom;
        self.dom_children = dom_children;
    }

    pub fn dominates(&self, a: BlockId, mut b: BlockId) -> bool {
        if a == b {
            return true;
        }
        let mut guard = 0;
        while let Some(parent) = self.idom.get(b).copied().flatten() {
            if parent == a {
                return true;
            }
            if parent == b || guard > self.blocks.len() {
                break;
            }
            b = parent;
            guard += 1;
        }
        false
    }

    fn compute_dominance_frontiers(&mut self) {
        let n = self.blocks.len();
        let mut df = vec![BTreeSet::new(); n];
        for b in 0..n {
            if self.blocks[b].preds.len() >= 2 {
                let Some(b_idom) = self.idom[b] else {
                    continue;
                };
                for &p in &self.blocks[b].preds {
                    let mut runner = p;
                    let mut guard = 0;
                    while runner != b_idom && guard <= n {
                        df[runner].insert(b);
                        match self.idom[runner] {
                            Some(next) if next != runner => runner = next,
                            _ => break,
                        }
                        guard += 1;
                    }
                }
            }
        }
        self.dom_frontiers = df;
    }

    /// Cytron et al. Minimal SSA construction (`mem2reg` + Phi insertion + Dominator-tree renaming).
    fn promote_to_minimal_ssa(&mut self) {
        let mut def_blocks: BTreeMap<String, BTreeSet<BlockId>> = BTreeMap::new();
        let mut read_vars: BTreeSet<String> = BTreeSet::new();
        let param_names: BTreeSet<String> = self.params.iter().map(|(n, _, _)| n.clone()).collect();
        for bb in &self.blocks {
            for inst in &bb.insts {
                match &inst.op {
                    SsaOp::StoreVar(v, _) => {
                        def_blocks.entry(v.clone()).or_default().insert(bb.id);
                    }
                    SsaOp::LoadVar(v) => {
                        read_vars.insert(v.clone());
                    }
                    _ => {}
                }
            }
        }
        // Any non-parameter local variable written but never read is a dead `let` eliminated by mem2reg!
        for var in def_blocks.keys() {
            if !param_names.contains(var) && !read_vars.contains(var) {
                self.stats.dce_removed += 1;
                self.modified = true;
            }
        }

        // 0. Compute variable liveness (`live_in[b]`) for Pruned SSA construction!
        //    Prevents inserting bogus incomplete Phis at outer merge blocks for block-scoped
        //    `let` variables declared inside `if`/`else`/`while` branches (e.g. HeapSort!).
        let n_blocks = self.blocks.len();
        let mut use_before_def: Vec<BTreeSet<String>> = vec![BTreeSet::new(); n_blocks];
        let mut kill_set: Vec<BTreeSet<String>> = vec![BTreeSet::new(); n_blocks];
        for bb in &self.blocks {
            for inst in &bb.insts {
                match &inst.op {
                    SsaOp::LoadVar(v) => {
                        if !kill_set[bb.id].contains(v) {
                            use_before_def[bb.id].insert(v.clone());
                        }
                    }
                    SsaOp::StoreVar(v, _) => {
                        kill_set[bb.id].insert(v.clone());
                    }
                    _ => {}
                }
            }
        }
        let mut live_in: Vec<BTreeSet<String>> = vec![BTreeSet::new(); n_blocks];
        let mut live_out: Vec<BTreeSet<String>> = vec![BTreeSet::new(); n_blocks];
        let mut liveness_changed = true;
        while liveness_changed {
            liveness_changed = false;
            for b in (0..n_blocks).rev() {
                let mut new_out = BTreeSet::new();
                let succs: Vec<BlockId> = match self.blocks[b].term {
                    Terminator::Jump(t) => vec![t],
                    Terminator::Branch {
                        then_bb, else_bb, ..
                    } => vec![then_bb, else_bb],
                    Terminator::Return(_) | Terminator::Unreachable => Vec::new(),
                };
                for s in succs {
                    if s < n_blocks {
                        for v in &live_in[s] {
                            new_out.insert(v.clone());
                        }
                    }
                }
                let mut new_in = use_before_def[b].clone();
                for v in &new_out {
                    if !kill_set[b].contains(v) {
                        new_in.insert(v.clone());
                    }
                }
                if new_out != live_out[b] || new_in != live_in[b] {
                    live_out[b] = new_out;
                    live_in[b] = new_in;
                    liveness_changed = true;
                }
            }
        }

        // 1. Insert Pruned Minimal Phi nodes at iterated dominance frontiers (only where live!)
        let mut phi_for: HashMap<(BlockId, String), ValueId> = HashMap::new();
        for (var, defs) in &def_blocks {
            let mut has_phi = BTreeSet::new();
            let mut worklist: VecDeque<BlockId> = defs.iter().copied().collect();
            let vty = self.var_types.get(var).cloned().unwrap_or(SsaType::U64);
            while let Some(b) = worklist.pop_front() {
                let df_list: Vec<BlockId> = self.dom_frontiers[b].iter().copied().collect();
                for d in df_list {
                    if live_in[d].contains(var) && has_phi.insert(d) {
                        let pid = self.next_val;
                        self.next_val += 1;
                        self.blocks[d].phis.push(PhiNode {
                            id: pid,
                            var_name: var.clone(),
                            ty: vty.clone(),
                            incoming: Vec::new(),
                        });
                        phi_for.insert((d, var.clone()), pid);
                        self.stats.phis_inserted += 1;
                        if !defs.contains(&d) {
                            worklist.push_back(d);
                        }
                    }
                }
            }
        }

        // 2. Rename variables down the dominator tree!
        let mut stacks: HashMap<String, Vec<ValueId>> = HashMap::new();
        let mut val_remap: HashMap<ValueId, ValueId> = HashMap::new();
        self.rename_block(self.entry, &mut stacks, &mut val_remap);

        // Apply remap to region metadata (`ForRange::iv_phi_id`, `start_val`, `end_val`)
        remap_region_vals(&mut self.region, &val_remap);
    }

    fn rename_block(
        &mut self,
        bb: BlockId,
        stacks: &mut HashMap<String, Vec<ValueId>>,
        val_remap: &mut HashMap<ValueId, ValueId>,
    ) {
        let mut pushed: Vec<String> = Vec::new();

        // Push Phi definitions for this block
        for phi in &self.blocks[bb].phis {
            stacks.entry(phi.var_name.clone()).or_default().push(phi.id);
            pushed.push(phi.var_name.clone());
        }

        // Rewrite LoadVar/StoreVar and remap instruction operands
        let mut new_insts = Vec::with_capacity(self.blocks[bb].insts.len());
        let old_insts = std::mem::take(&mut self.blocks[bb].insts);
        for mut inst in old_insts {
            inst.op.remap_operands(val_remap);
            match &inst.op {
                SsaOp::LoadVar(var) => {
                    if let Some(&cur) = stacks.get(var).and_then(|st| st.last()) {
                        val_remap.insert(inst.id, cur);
                        continue; // LoadVar completely eliminated!
                    }
                }
                SsaOp::StoreVar(var, val) => {
                    let v = *val;
                    stacks.entry(var.clone()).or_default().push(v);
                    pushed.push(var.clone());
                    continue; // StoreVar completely eliminated!
                }
                _ => {}
            }
            new_insts.push(inst);
        }
        self.blocks[bb].insts = new_insts;

        // Remap terminator operands
        match &mut self.blocks[bb].term {
            Terminator::Branch { cond, .. } => {
                *cond = resolve_remap(*cond, val_remap);
            }
            Terminator::Return(Some(v)) => {
                *v = resolve_remap(*v, val_remap);
            }
            _ => {}
        }

        // Fill Phi incoming slots in each CFG successor
        let succs = self.blocks[bb].succs.clone();
        for s in succs {
            for phi in &mut self.blocks[s].phis {
                if let Some(&cur) = stacks.get(&phi.var_name).and_then(|st| st.last()) {
                    if !phi.incoming.iter().any(|(pb, _)| *pb == bb) {
                        phi.incoming.push((bb, cur));
                    }
                }
            }
        }

        // Recurse into dominator-tree children
        let children = self.dom_children[bb].clone();
        for c in children {
            self.rename_block(c, stacks, val_remap);
        }

        // Pop definitions made in this block
        for var in pushed {
            if let Some(st) = stacks.get_mut(&var) {
                st.pop();
            }
        }
    }

    // ========================================================================
    // PASS 6: FORMAL SSA INVARIANT VERIFIER
    // ========================================================================

    pub fn verify_ssa(&self) -> Result<(), String> {
        let mut def_loc: HashMap<ValueId, (BlockId, usize)> = HashMap::new(); // (bb, order: 0=phi, 1+i=inst)
        let reachable: BTreeSet<BlockId> = self.compute_rpo().into_iter().collect();

        for &bid in &reachable {
            let bb = &self.blocks[bid];
            for phi in &bb.phis {
                if def_loc.insert(phi.id, (bid, 0)).is_some() {
                    return Err(format!("SSA violation: duplicate def of %v{}", phi.id));
                }
            }
            for (idx, inst) in bb.insts.iter().enumerate() {
                if def_loc.insert(inst.id, (bid, idx + 1)).is_some() {
                    return Err(format!("SSA violation: duplicate def of %v{}", inst.id));
                }
            }
        }

        let check_dom = |use_bb: BlockId, use_pos: usize, val: ValueId| -> Result<(), String> {
            let Some(&(def_bb, def_pos)) = def_loc.get(&val) else {
                return Err(format!(
                    "SSA violation in `{}` bb{}: use of undefined %v{}",
                    self.name, use_bb, val
                ));
            };
            if def_bb == use_bb {
                if def_pos >= use_pos {
                    return Err(format!(
                        "SSA violation in `{}` bb{}: %v{} used before def",
                        self.name, use_bb, val
                    ));
                }
                return Ok(());
            }
            if !self.dominates(def_bb, use_bb) {
                return Err(format!(
                    "SSA violation in `{}`: def of %v{} in bb{} does not dominate use in bb{}",
                    self.name, val, def_bb, use_bb
                ));
            }
            Ok(())
        };

        for &bid in &reachable {
            let bb = &self.blocks[bid];
            for phi in &bb.phis {
                for &(pred, v) in &phi.incoming {
                    if !reachable.contains(&pred) {
                        continue;
                    }
                    if !bb.preds.contains(&pred) {
                        return Err(format!(
                            "SSA violation: phi %v{} in bb{} references non-pred bb{}",
                            phi.id, bid, pred
                        ));
                    }
                    // Operand `v` must dominate `pred` (at end of `pred`)
                    check_dom(pred, usize::MAX, v)?;
                }
            }
            for (idx, inst) in bb.insts.iter().enumerate() {
                for op in inst.op.operands() {
                    check_dom(bid, idx + 1, op)?;
                }
            }
            match bb.term {
                Terminator::Branch { cond, .. } => check_dom(bid, usize::MAX, cond)?,
                Terminator::Return(Some(v)) => check_dom(bid, usize::MAX, v)?,
                _ => {}
            }
        }
        Ok(())
    }
}

fn resolve_remap(mut v: ValueId, map: &HashMap<ValueId, ValueId>) -> ValueId {
    let mut guard = 0;
    while let Some(&next) = map.get(&v) {
        if next == v || guard > 32 {
            break;
        }
        v = next;
        guard += 1;
    }
    v
}

fn remap_region_vals(r: &mut Region, map: &HashMap<ValueId, ValueId>) {
    match r {
        Region::Block(_) => {}
        Region::Seq(rs) => {
            for sub in rs {
                remap_region_vals(sub, map);
            }
        }
        Region::If {
            then_region,
            else_region,
            ..
        } => {
            remap_region_vals(then_region, map);
            remap_region_vals(else_region, map);
        }
        Region::While { body_region, .. } => remap_region_vals(body_region, map),
        Region::ForRange {
            start_val,
            end_val,
            iv_phi_id,
            body_region,
            ..
        } => {
            *start_val = resolve_remap(*start_val, map);
            *end_val = resolve_remap(*end_val, map);
            *iv_phi_id = resolve_remap(*iv_phi_id, map);
            remap_region_vals(body_region, map);
        }
    }
}

fn collect_region_roots(r: &Region, live: &mut BTreeSet<ValueId>, wl: &mut VecDeque<ValueId>) {
    match r {
        Region::Block(_) => {}
        Region::Seq(rs) => {
            for sub in rs {
                collect_region_roots(sub, live, wl);
            }
        }
        Region::If {
            then_region,
            else_region,
            ..
        } => {
            collect_region_roots(then_region, live, wl);
            collect_region_roots(else_region, live, wl);
        }
        Region::While { body_region, .. } => collect_region_roots(body_region, live, wl),
        Region::ForRange {
            start_val,
            end_val,
            iv_phi_id,
            body_region,
            ..
        } => {
            for &v in &[*start_val, *end_val, *iv_phi_id] {
                if live.insert(v) {
                    wl.push_back(v);
                }
            }
            collect_region_roots(body_region, live, wl);
        }
    }
}

#[cfg(test)]
mod tests;
