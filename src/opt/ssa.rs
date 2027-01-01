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
//!   5. **GVN**: interns pure expressions and bounded associative alternatives in dominance
//!      order, folding identities and reusing available values without moving computations.
//!   6. **LICM (Natural Loop Detection & Loop-Invariant Code Motion)**: detects dominator
//!      back-edges and hoists pure loop-invariant computations into loop preheaders.
//!   7. **SSA Induction-Variable Bounds-Check Elimination**: proves `0 <= iv < vec.len()` on
//!      SSA loop phis and lowers `VecGet`/`VecSet` to unchecked accesses.
//!   8. **Copy Propagation + Reverse Mark-Sweep SSA Dead Code Elimination (DCE)**.
//!   9. **Formal SSA Invariant Verifier (`verify_ssa`)**: verifies single-definition and strict
//!      dominance of every use and phi incoming operand before structured De-SSA writeback!

use crate::ast::*;
use crate::backend::integer::Fault;
use crate::verify::expr_ty::DeclaredTypes;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

mod affine;
mod alias;
mod cfg_build;
mod desugar;
mod dom;
mod fusion;
mod guards;
mod gvn;
mod inline;
mod liveness;
mod lower;
mod normalize;
mod passes;
mod ranges;
mod reconstruct;
mod relations;
pub mod simd;

pub(crate) use crate::frontend::fn_key::opened_size;
pub(crate) use affine::{Affine, AffineKernel, AffineReduction, Guard, LaneTest};
pub(crate) use liveness::LiveRanges;
pub(crate) use lower::SsaDebug;
pub use simd::{SsaSimdKind, SsaSimdLoop, VecSimdOp, detect_ssa_simd_loops};

use cfg_build::*;
use desugar::*;
use dom::*;
use guards::Guards;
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
    pub overflow_checks_elided: usize,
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
            TypeExpr::Fn { .. } => SsaType::Ptr(ty.display()),
            TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => SsaType::Ptr(n.clone()),
            TypeExpr::Union(_) => SsaType::Agg(ty.clone()),
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => Self::from_type_expr(inner),
        }
    }

    pub(crate) fn from_type_expr_full(ty: &TypeExpr, module: &SsaLowering) -> Self {
        match ty {
            TypeExpr::Fn { .. } => SsaType::Ptr(ty.display()),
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
        c_signature: CSignature,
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
        fault: Fault,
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
        let mut out = Vec::new();
        self.visit_operands(|v| out.push(v));
        out
    }

    /// Walk uses in evaluation order without allocating an operand list.
    pub(crate) fn visit_operands(&self, mut use_val: impl FnMut(ValueId)) {
        match self {
            SsaOp::Copy(v)
            | SsaOp::UnaryOp { val: v, .. }
            | SsaOp::StoreVar(_, v)
            | SsaOp::Crc32Byte { val: v } => use_val(*v),
            SsaOp::BinOp { lhs, rhs, .. } => {
                use_val(*lhs);
                use_val(*rhs);
            }
            SsaOp::Select {
                cond,
                then_val,
                else_val,
            } => {
                use_val(*cond);
                use_val(*then_val);
                use_val(*else_val);
            }
            SsaOp::RuntimeCall { args, .. } | SsaOp::Call { args, .. } => {
                for &(_, v) in args {
                    use_val(v);
                }
            }
            SsaOp::MethodCall {
                receiver_val, args, ..
            } => {
                if let Some(rv) = receiver_val {
                    use_val(*rv);
                }
                for &(_, v) in args {
                    use_val(v);
                }
            }
            SsaOp::VecGet { vec_val, idx, .. } => {
                use_val(*vec_val);
                use_val(*idx);
            }
            SsaOp::VecSet {
                vec_val, idx, val, ..
            } => {
                use_val(*vec_val);
                use_val(*idx);
                use_val(*val);
            }
            SsaOp::VecLen { vec_val, .. } => use_val(*vec_val),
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
            | SsaOp::Assert { cond: ptr, .. }
            | SsaOp::CtxLoad { ctx_ptr: ptr, .. } => use_val(*ptr),
            SsaOp::Store { ptr, val } => {
                use_val(*ptr);
                use_val(*val);
            }
            SsaOp::StructInit { fields, .. }
            | SsaOp::VariantInit { fields, .. }
            | SsaOp::ExternCall { args: fields, .. }
            | SsaOp::Print { args: fields }
            | SsaOp::ParallelCall {
                captures: fields, ..
            } => {
                fields.iter().copied().for_each(use_val);
            }
            SsaOp::ParForCall {
                start,
                end,
                captures,
                ..
            } => {
                use_val(*start);
                use_val(*end);
                captures.iter().copied().for_each(use_val);
            }
            SsaOp::TableOp(top) => match top {
                SsaTableOp::Load { key, .. } => use_val(*key),
                SsaTableOp::Store { key, val, .. } => {
                    use_val(*key);
                    use_val(*val);
                }
                SsaTableOp::Insert { args, .. } => args.iter().copied().for_each(use_val),
                SsaTableOp::Reserve { cap, .. } => use_val(*cap),
                SsaTableOp::FillSeq { n, start, .. } => {
                    use_val(*n);
                    use_val(*start);
                }
                SsaTableOp::AddAll { delta, .. } => use_val(*delta),
                SsaTableOp::MapGpu { mul, add, .. }
                | SsaTableOp::MapReduceSumGpu { mul, add, .. } => {
                    use_val(*mul);
                    use_val(*add);
                }
                SsaTableOp::GpuApply { extra, .. } | SsaTableOp::GpuApply2 { extra, .. } => {
                    if let Some(v) = extra {
                        use_val(*v);
                    }
                }
                SsaTableOp::Len { .. } | SsaTableOp::Clear { .. } | SsaTableOp::Sum { .. } => {}
            },
            _ => {}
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
            | SsaOp::Assert { cond: ptr, .. }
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

            if verified
                && ssa_fn.modified
                && !ssa_fn.has_early_return
                && let Some(new_body) = reconstruct_ast_from_ssa(&ssa_fn, f.body.span)
            {
                f.body = new_body;
                total.functions_rewritten += 1;
            }
        }
    }
    total
}

/// Lookup tables over one module. Building them costs O(module), so build one value per
/// compile and share it between all functions (and threads).
pub(crate) struct SsaLowering<'a> {
    types: DeclaredTypes,
    structs: HashMap<&'a str, &'a StructDef>,
    typestates: HashMap<&'a str, &'a TypestateDef>,
    tables: HashMap<&'a str, &'a TableDef>,
    fns: HashMap<&'a str, &'a FnDef>,
    extern_fns: HashMap<&'a str, &'a ExternFnDef>,
    sigs: BTreeMap<String, FnSigInfo>,
    /// The functions whose calls the direct backends lower in place, with their sizes.
    opened: HashMap<&'a str, usize>,
    /// The target has no threads: `par_for` is a loop, and `parallel` runs in order.
    one_thread: bool,
}
impl<'a> SsaLowering<'a> {
    pub(crate) fn for_one_thread(module: &'a Module) -> Self {
        Self {
            one_thread: true,
            ..Self::new(module)
        }
    }

    pub(crate) fn new(module: &'a Module) -> Self {
        let mut index = Self {
            structs: HashMap::new(),
            typestates: HashMap::new(),
            tables: HashMap::new(),
            fns: HashMap::new(),
            extern_fns: HashMap::new(),
            sigs: collect_fn_sigs(module),
            types: DeclaredTypes::of(module),
            opened: HashMap::new(),
            one_thread: false,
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
        if !index.typestates.is_empty() {
            let is_enum = |name: &str| index.typestates.contains_key(name);
            let fns = module.items.iter().filter_map(|item| match item {
                Item::Fn(f) => Some(f),
                _ => None,
            });
            // The last of several functions with one name counts, as in `fns`.
            let sizes = fns.map(|f| (f.name.as_str(), opened_size(f, is_enum)));
            let last: BTreeMap<_, _> = sizes.collect();
            let opened = last
                .into_iter()
                .filter_map(|(name, size)| Some((name, size?)));
            index.opened = opened.collect();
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
        if !f.memo {
            ssa_fn.eliminate_self_tail_calls();
        }
        ssa_fn.run_pipeline();
        ssa_fn.verify_ssa().is_ok().then_some(ssa_fn)
    }

    /// `promoted` plus the optimization pipeline both native emitters expect.
    pub(crate) fn for_codegen(&self, f: &FnDef) -> Option<SsaFn> {
        let mut ssa_fn = self.promoted(f)?;
        if !f.memo {
            ssa_fn.eliminate_self_tail_calls();
        }
        ssa_fn.run_pipeline();
        let branches = ssa_fn.stats.branches_pruned;
        ssa_fn.if_convert_diamonds();
        ssa_fn.recognize_crc32_idioms();
        if ssa_fn.stats.branches_pruned != branches {
            // A split reduction leaves its old update dead. The unrollers refuse a body with it.
            ssa_fn.run_copy_prop_and_dce();
        }
        ssa_fn.merge_linear_blocks();
        ssa_fn.fuse_vec_sum();
        ssa_fn.verify_ssa().is_ok().then_some(ssa_fn)
    }

    /// Complete AST -> SSA IR lowering covering 100% of Axiom constructs (structs, enums,
    /// unions, tables, mut params, strings, extern fn, concurrency, arena, match, etc.).
    pub(crate) fn lower_full(
        &self,
        f: &FnDef,
        par_counter: &mut usize,
    ) -> Result<(SsaFn, Vec<SsaFn>), String> {
        lower::lower_fn_to_full_ssa(f, self, par_counter)
    }
}

/// Lowers one function. It indexes the whole module, so a loop over functions must share
/// one `SsaLowering` instead.
pub fn build_verified_ssa_fn_for_codegen(f: &FnDef, m: &Module) -> Option<SsaFn> {
    SsaLowering::new(m).for_codegen(f)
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

    let mut par_counter = 0;
    for item in &m_copy.items {
        let Item::Fn(f) = item else { continue };
        if !f.type_params.is_empty() || f.tier == Tier::Gpu || f.memo {
            continue;
        }
        if let Some(mut body) = lowering.promoted(f) {
            body.run_pipeline();
            functions.push(body);
        } else if let Ok((body, workers)) = lowering.lower_full(f, &mut par_counter) {
            // Full lowering already ran its own pipeline, including slot promotion.
            functions.push(body);
            functions.extend(workers);
        }
    }
    for ssa_fn in &functions {
        stats.functions_lowered += 1;
        stats.basic_blocks_built += ssa_fn.blocks.len();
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

#[cfg(test)]
mod tests;
