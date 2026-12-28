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
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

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

    pub fn to_type_expr(&self) -> TypeExpr {
        match self {
            SsaType::U64 => TypeExpr::U64,
            SsaType::I64 => TypeExpr::I64,
            SsaType::F64 => TypeExpr::F64,
            SsaType::Bool => TypeExpr::Bool,
            SsaType::Str => TypeExpr::Str,
            SsaType::Ptr(n) => TypeExpr::Named(n.clone()),
            SsaType::Unit => TypeExpr::Unit,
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
        }
    }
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
    // Pre-SSA memory ops eliminated completely by `mem2reg`!
    LoadVar(String),
    StoreVar(String, ValueId),
}

impl SsaOp {
    pub fn is_pure(&self) -> bool {
        match self {
            SsaOp::Param(_, _)
            | SsaOp::ConstInt(_)
            | SsaOp::ConstFloat(_)
            | SsaOp::ConstBool(_)
            | SsaOp::ConstStr(_)
            | SsaOp::Copy(_)
            | SsaOp::UnaryOp { .. }
            | SsaOp::VecLen { .. }
            | SsaOp::Select { .. }
            | SsaOp::Crc32Byte { .. } => true,
            SsaOp::BinOp { op, .. } => !matches!(op, BinOp::Div | BinOp::Mod),
            SsaOp::Call { pure, .. } => *pure,
            SsaOp::MethodCall { pure, .. } => *pure,
            SsaOp::VecGet { .. } => true,
            SsaOp::VecSet { .. } | SsaOp::LoadVar(_) | SsaOp::StoreVar(_, _) => false,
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
            | SsaOp::Crc32Byte { .. } => true,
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
            SsaOp::Call { args, .. } => args.iter().map(|(_, v)| *v).collect(),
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
            SsaOp::Call { args, .. } => {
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

/// Build and optimize a single verified `SsaFn` ready for SSA-Direct native machine codegen
/// (`codegen_ssa_arm64` / `codegen_ssa_x86_64`).
pub fn build_verified_ssa_fn_for_codegen(f: &FnDef, m: &Module) -> Option<SsaFn> {
    if !f.type_params.is_empty() || f.tier == Tier::Gpu || f.memo {
        return None;
    }
    let mut f_copy = f.clone();
    desugar_if_exprs_block(&mut f_copy.body, &f_copy.ret_ty, &mut 0);
    alpha_rename_fn_body(&mut f_copy);
    if !is_fn_ssa_eligible(&f_copy) {
        return None;
    }
    let fn_sigs = collect_fn_sigs(m);
    let mut ssa_fn = build_ssa_fn(&f_copy, &fn_sigs)?;
    ssa_fn.run_pipeline();
    ssa_fn.if_convert_diamonds();
    ssa_fn.recognize_crc32_idioms();
    ssa_fn.merge_linear_blocks();
    if ssa_fn.verify_ssa().is_ok() {
        Some(ssa_fn)
    } else {
        None
    }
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

fn desugar_if_exprs_block(blk: &mut Block, tail_ty: &TypeExpr, counter: &mut usize) {
    let mut new_stmts = Vec::with_capacity(blk.stmts.len());
    for mut s in std::mem::take(&mut blk.stmts) {
        match s {
            Stmt::Let {
                mutable,
                name,
                ty,
                value:
                    Expr::IfExpr {
                        cond,
                        mut then_blk,
                        mut else_blk,
                        span: ispan,
                    },
                span,
            } => {
                desugar_if_exprs_block(
                    &mut then_blk,
                    ty.as_ref().unwrap_or(&TypeExpr::U64),
                    counter,
                );
                desugar_if_exprs_block(
                    &mut else_blk,
                    ty.as_ref().unwrap_or(&TypeExpr::U64),
                    counter,
                );
                if let (Some(tt), Some(et)) = (then_blk.tail.take(), else_blk.tail.take()) {
                    let init_v = default_zero_for_ty(ty.as_ref(), span);
                    new_stmts.push(Stmt::Let {
                        mutable: true,
                        name: name.clone(),
                        ty,
                        value: init_v,
                        span,
                    });
                    then_blk.stmts.push(Stmt::Assign {
                        target: LValue::Var(name.clone(), ispan),
                        op: AssignOp::Assign,
                        value: *tt,
                        span: ispan,
                    });
                    else_blk.stmts.push(Stmt::Assign {
                        target: LValue::Var(name, ispan),
                        op: AssignOp::Assign,
                        value: *et,
                        span: ispan,
                    });
                    let _ = mutable;
                    new_stmts.push(Stmt::If {
                        cond: *cond,
                        then_blk,
                        else_blk: Some(else_blk),
                        span: ispan,
                    });
                    continue;
                }
                // Put back if non-tail
                new_stmts.push(Stmt::Let {
                    mutable,
                    name,
                    ty,
                    value: Expr::IfExpr {
                        cond,
                        then_blk,
                        else_blk,
                        span: ispan,
                    },
                    span,
                });
            }
            Stmt::If {
                ref mut then_blk,
                ref mut else_blk,
                ..
            } => {
                desugar_if_exprs_block(then_blk, &TypeExpr::Unit, counter);
                if let Some(eb) = else_blk {
                    desugar_if_exprs_block(eb, &TypeExpr::Unit, counter);
                }
                new_stmts.push(s);
            }
            Stmt::While { ref mut body, .. } | Stmt::ForRange { ref mut body, .. } => {
                desugar_if_exprs_block(body, &TypeExpr::Unit, counter);
                new_stmts.push(s);
            }
            other => new_stmts.push(other),
        }
    }
    blk.stmts = new_stmts;
    if let Some(tail_box) = blk.tail.take() {
        if let Expr::IfExpr {
            cond,
            mut then_blk,
            mut else_blk,
            span: ispan,
        } = *tail_box
        {
            desugar_if_exprs_block(&mut then_blk, tail_ty, counter);
            desugar_if_exprs_block(&mut else_blk, tail_ty, counter);
            if let (Some(tt), Some(et)) = (then_blk.tail.take(), else_blk.tail.take()) {
                *counter += 1;
                let tmp = format!("__ssa_if_tail_{}", *counter);
                blk.stmts.push(Stmt::Let {
                    mutable: true,
                    name: tmp.clone(),
                    ty: Some(tail_ty.clone()),
                    value: default_zero_for_ty(Some(tail_ty), ispan),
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
                blk.stmts.push(Stmt::If {
                    cond: *cond,
                    then_blk,
                    else_blk: Some(else_blk),
                    span: ispan,
                });
                blk.tail = Some(Box::new(Expr::Var(tmp, ispan)));
                return;
            }
            blk.tail = Some(Box::new(Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                span: ispan,
            }));
        } else {
            blk.tail = Some(tail_box);
        }
    }
}

/// Build and optimize an `SsaModule` for inspection, `--emit-ssa` dumping, or unit verification.
pub fn lower_and_optimize_module(m: &Module) -> SsaModule {
    let mut m_copy = m.clone();
    let inlined = inline_small_pure_fns(&mut m_copy);
    let fn_sigs = collect_fn_sigs(&m_copy);
    let mut functions = Vec::new();
    let mut stats = SsaOptStats {
        fns_inlined: inlined,
        ..Default::default()
    };

    for item in &m_copy.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() || !is_fn_ssa_eligible(f) {
                continue;
            }
            if let Some(mut ssa_fn) = build_ssa_fn(f, &fn_sigs) {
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
    }
}

// ============================================================================
// ELIGIBILITY CHECK & CFG BUILDER
// ============================================================================

struct FnSigInfo {
    ret_ty: SsaType,
    is_pure: bool,
}

fn collect_fn_sigs(m: &Module) -> BTreeMap<String, FnSigInfo> {
    let mut map = BTreeMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if f.type_params.is_empty() {
                let has_mut_or_take = f.params.iter().any(|p| p.mode != ParamMode::Read);
                map.insert(
                    f.name.clone(),
                    FnSigInfo {
                        ret_ty: SsaType::from_type_expr(&f.ret_ty),
                        is_pure: f.uses.is_empty() && f.fails.is_empty() && !has_mut_or_take,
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
    if !is_scalar_or_vec_ty(&f.ret_ty) {
        return false;
    }
    if f.params
        .iter()
        .any(|p| !is_scalar_or_vec_ty(&p.ty) || p.mode != ParamMode::Read)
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
                    | "KvCache"
                    | "Gguf"
                    | "HttpRouter"
                    | "Tokenizer"
                    | "Net"
                    | "Fs"
                    | "Json"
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
                    let (val, vty) = self.lower_expr(value);
                    let final_ty = ty.as_ref().map(SsaType::from_type_expr).unwrap_or(vty);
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
                    let (rhs, _) = self.lower_expr(value);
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
                    UnaryOp::Neg => vty,
                };
                (
                    self.emit(ty.clone(), SsaOp::UnaryOp { op: *op, val: v }, *span),
                    ty,
                )
            }
            Expr::Binary { op, lhs, rhs, span } => {
                let (l, lty) = self.lower_expr(lhs);
                let (r, rty) = self.lower_expr(rhs);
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
                let (ret_ty, pure) = self
                    .fn_sigs
                    .get(callee)
                    .map(|s| (s.ret_ty.clone(), s.is_pure))
                    .unwrap_or((SsaType::U64, false));
                (
                    self.emit(
                        ret_ty.clone(),
                        SsaOp::Call {
                            callee: callee.clone(),
                            args: lowered_args,
                            pure,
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
                        let (idx, _) = self.lower_expr(&args[0].expr);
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
                        let (idx, _) = self.lower_expr(&args[0].expr);
                        let (val, _) = self.lower_expr(&args[1].expr);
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
                        let lowered_args: Vec<(ParamMode, ValueId)> = args
                            .iter()
                            .map(|a| (a.mode, self.lower_expr(&a.expr).0))
                            .collect();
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
    // UNIFIED SSA OPTIMIZATION PIPELINE
    // ========================================================================

    pub fn run_pipeline(&mut self) {
        for _round in 0..2 {
            let before = (
                self.stats.constants_folded,
                self.stats.branches_pruned,
                self.stats.gvn_eliminated,
                self.stats.licm_hoisted,
                self.stats.bounds_elided,
                self.stats.dce_removed,
            );
            self.run_sccp();
            self.run_gvn();
            self.run_licm();
            self.run_ssa_bounds_elision();
            self.run_copy_prop_and_dce();
            let after = (
                self.stats.constants_folded,
                self.stats.branches_pruned,
                self.stats.gvn_eliminated,
                self.stats.licm_hoisted,
                self.stats.bounds_elided,
                self.stats.dce_removed,
            );
            if after == before {
                break;
            }
            self.modified = true;
        }
    }

    // ========================================================================
    // PASS 1: SPARSE CONDITIONAL CONSTANT PROPAGATION (SCCP — WEGMAN & ZADECK)
    // ========================================================================

    fn run_sccp(&mut self) {
        #[derive(Debug, Clone, PartialEq)]
        enum Lat {
            Top,
            Int(i128),
            Float(f64),
            Bool(bool),
            Overdefined,
        }

        let meet = |a: &Lat, b: &Lat| -> Lat {
            match (a, b) {
                (Lat::Top, x) | (x, Lat::Top) => x.clone(),
                (Lat::Int(x), Lat::Int(y)) if x == y => Lat::Int(*x),
                (Lat::Float(x), Lat::Float(y)) if x.to_bits() == y.to_bits() => Lat::Float(*x),
                (Lat::Bool(x), Lat::Bool(y)) if x == y => Lat::Bool(*x),
                _ => Lat::Overdefined,
            }
        };

        let mut lat: HashMap<ValueId, Lat> = HashMap::new();
        let mut exec_edges: BTreeSet<(BlockId, BlockId)> = BTreeSet::new();
        let mut exec_blocks: BTreeSet<BlockId> = BTreeSet::new();
        let mut cfg_wl: VecDeque<BlockId> = VecDeque::new();
        let mut ssa_wl: VecDeque<ValueId> = VecDeque::new();

        // Build def-use map
        let mut uses: HashMap<ValueId, Vec<BlockId>> = HashMap::new();
        for bb in &self.blocks {
            for phi in &bb.phis {
                for &(_, v) in &phi.incoming {
                    uses.entry(v).or_default().push(bb.id);
                }
            }
            for inst in &bb.insts {
                for opv in inst.op.operands() {
                    uses.entry(opv).or_default().push(bb.id);
                }
            }
            if let Terminator::Branch { cond, .. } = bb.term {
                uses.entry(cond).or_default().push(bb.id);
            }
        }

        exec_blocks.insert(self.entry);
        cfg_wl.push_back(self.entry);

        let eval_inst = |inst: &SsaInst, lat: &HashMap<ValueId, Lat>| -> Lat {
            let get = |v: ValueId| lat.get(&v).cloned().unwrap_or(Lat::Top);
            match &inst.op {
                SsaOp::ConstInt(c) => Lat::Int(*c),
                SsaOp::ConstFloat(f) => Lat::Float(*f),
                SsaOp::ConstBool(b) => Lat::Bool(*b),
                SsaOp::Copy(v) => get(*v),
                SsaOp::UnaryOp { op, val } => match (op, get(*val)) {
                    (UnaryOp::Neg, Lat::Int(x)) => Lat::Int(x.wrapping_neg()),
                    (UnaryOp::Neg, Lat::Float(x)) => Lat::Float(-x),
                    (UnaryOp::Not, Lat::Bool(b)) => Lat::Bool(!b),
                    (_, Lat::Top) => Lat::Top,
                    _ => Lat::Overdefined,
                },
                SsaOp::BinOp { op, lhs, rhs } => {
                    let (a, b) = (get(*lhs), get(*rhs));
                    if matches!(a, Lat::Overdefined) || matches!(b, Lat::Overdefined) {
                        return Lat::Overdefined;
                    }
                    match (a, b) {
                        (Lat::Int(x), Lat::Int(y)) => {
                            let is_u64 = inst.ty == SsaType::U64;
                            match op {
                                BinOp::Add => x
                                    .checked_add(y)
                                    .filter(|r| !is_u64 || (*r >= 0 && *r <= u64::MAX as i128))
                                    .map(Lat::Int)
                                    .unwrap_or(Lat::Overdefined),
                                BinOp::Sub => x
                                    .checked_sub(y)
                                    .filter(|r| !is_u64 || (*r >= 0 && *r <= u64::MAX as i128))
                                    .map(Lat::Int)
                                    .unwrap_or(Lat::Overdefined),
                                BinOp::Mul => x
                                    .checked_mul(y)
                                    .filter(|r| !is_u64 || (*r >= 0 && *r <= u64::MAX as i128))
                                    .map(Lat::Int)
                                    .unwrap_or(Lat::Overdefined),
                                BinOp::WrapAdd => {
                                    if is_u64 {
                                        Lat::Int((x as u64).wrapping_add(y as u64) as i128)
                                    } else {
                                        Lat::Int((x as i64).wrapping_add(y as i64) as i128)
                                    }
                                }
                                BinOp::WrapSub => {
                                    if is_u64 {
                                        Lat::Int((x as u64).wrapping_sub(y as u64) as i128)
                                    } else {
                                        Lat::Int((x as i64).wrapping_sub(y as i64) as i128)
                                    }
                                }
                                BinOp::WrapMul => {
                                    if is_u64 {
                                        Lat::Int((x as u64).wrapping_mul(y as u64) as i128)
                                    } else {
                                        Lat::Int((x as i64).wrapping_mul(y as i64) as i128)
                                    }
                                }
                                BinOp::Div if y != 0 => Lat::Int(x / y),
                                BinOp::Mod if y != 0 => Lat::Int(x % y),
                                BinOp::BitAnd => Lat::Int(x & y),
                                BinOp::BitOr => Lat::Int(x | y),
                                BinOp::BitXor => Lat::Int(x ^ y),
                                BinOp::Shl if (0..64).contains(&y) => {
                                    Lat::Int(((x as u64).wrapping_shl(y as u32)) as i128)
                                }
                                BinOp::Shr if (0..64).contains(&y) => {
                                    Lat::Int(((x as u64).wrapping_shr(y as u32)) as i128)
                                }
                                BinOp::Eq => Lat::Bool(x == y),
                                BinOp::Ne => Lat::Bool(x != y),
                                BinOp::Lt => Lat::Bool(x < y),
                                BinOp::Le => Lat::Bool(x <= y),
                                BinOp::Gt => Lat::Bool(x > y),
                                BinOp::Ge => Lat::Bool(x >= y),
                                _ => Lat::Overdefined,
                            }
                        }
                        (Lat::Float(x), Lat::Float(y)) => match op {
                            BinOp::Add => Lat::Float(x + y),
                            BinOp::Sub => Lat::Float(x - y),
                            BinOp::Mul => Lat::Float(x * y),
                            BinOp::Div if y != 0.0 => Lat::Float(x / y),
                            BinOp::Lt => Lat::Bool(x < y),
                            BinOp::Le => Lat::Bool(x <= y),
                            BinOp::Gt => Lat::Bool(x > y),
                            BinOp::Ge => Lat::Bool(x >= y),
                            _ => Lat::Overdefined,
                        },
                        (Lat::Bool(x), Lat::Bool(y)) => match op {
                            BinOp::And => Lat::Bool(x && y),
                            BinOp::Or => Lat::Bool(x || y),
                            BinOp::Eq => Lat::Bool(x == y),
                            BinOp::Ne => Lat::Bool(x != y),
                            _ => Lat::Overdefined,
                        },
                        (Lat::Top, _) | (_, Lat::Top) => Lat::Top,
                        _ => Lat::Overdefined,
                    }
                }
                _ => Lat::Overdefined,
            }
        };

        let mut iter_guard = 0usize;
        while (!cfg_wl.is_empty() || !ssa_wl.is_empty()) && iter_guard < 10_000 {
            iter_guard += 1;
            let b_id = if let Some(b) = cfg_wl.pop_front() {
                b
            } else if let Some(v) = ssa_wl.pop_front() {
                if let Some(ubbs) = uses.get(&v) {
                    for &ub in ubbs {
                        if exec_blocks.contains(&ub) {
                            cfg_wl.push_back(ub);
                        }
                    }
                }
                continue;
            } else {
                break;
            };

            // Evaluate Phis (ONLY from executable incoming edges!)
            for phi in &self.blocks[b_id].phis {
                let mut acc = Lat::Top;
                for &(pred, v) in &phi.incoming {
                    if exec_edges.contains(&(pred, b_id)) {
                        let vl = lat.get(&v).cloned().unwrap_or(Lat::Top);
                        acc = meet(&acc, &vl);
                    }
                }
                let prev = lat.get(&phi.id).cloned().unwrap_or(Lat::Top);
                if acc != prev {
                    lat.insert(phi.id, acc);
                    ssa_wl.push_back(phi.id);
                }
            }

            // Evaluate instructions
            for inst in &self.blocks[b_id].insts {
                let nv = eval_inst(inst, &lat);
                let prev = lat.get(&inst.id).cloned().unwrap_or(Lat::Top);
                if nv != prev {
                    lat.insert(inst.id, nv);
                    ssa_wl.push_back(inst.id);
                }
            }

            // Evaluate terminator
            match self.blocks[b_id].term {
                Terminator::Jump(t) => {
                    if exec_edges.insert((b_id, t)) {
                        exec_blocks.insert(t);
                        cfg_wl.push_back(t);
                    }
                }
                Terminator::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } => match lat.get(&cond).cloned().unwrap_or(Lat::Top) {
                    Lat::Bool(true) => {
                        if exec_edges.insert((b_id, then_bb)) {
                            exec_blocks.insert(then_bb);
                            cfg_wl.push_back(then_bb);
                        }
                    }
                    Lat::Bool(false) => {
                        if exec_edges.insert((b_id, else_bb)) {
                            exec_blocks.insert(else_bb);
                            cfg_wl.push_back(else_bb);
                        }
                    }
                    Lat::Overdefined => {
                        if exec_edges.insert((b_id, then_bb)) {
                            exec_blocks.insert(then_bb);
                            cfg_wl.push_back(then_bb);
                        }
                        if exec_edges.insert((b_id, else_bb)) {
                            exec_blocks.insert(else_bb);
                            cfg_wl.push_back(else_bb);
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        // Materialize folded constants & prune constant branches!
        let mut cfg_changed = false;
        for bb in &mut self.blocks {
            if !exec_blocks.contains(&bb.id) {
                continue;
            }
            for inst in &mut bb.insts {
                if !matches!(
                    inst.op,
                    SsaOp::ConstInt(_)
                        | SsaOp::ConstFloat(_)
                        | SsaOp::ConstBool(_)
                        | SsaOp::ConstStr(_)
                        | SsaOp::Param(_, _)
                ) && inst.op.is_pure()
                {
                    match lat.get(&inst.id) {
                        Some(Lat::Int(c)) => {
                            inst.op = SsaOp::ConstInt(*c);
                            self.stats.constants_folded += 1;
                        }
                        Some(Lat::Float(f)) => {
                            inst.op = SsaOp::ConstFloat(*f);
                            self.stats.constants_folded += 1;
                        }
                        Some(Lat::Bool(b)) => {
                            inst.op = SsaOp::ConstBool(*b);
                            self.stats.constants_folded += 1;
                        }
                        _ => {}
                    }
                }
            }
            if let Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } = bb.term
            {
                if let Some(Lat::Bool(b)) = lat.get(&cond) {
                    bb.term = Terminator::Jump(if *b { then_bb } else { else_bb });
                    self.stats.branches_pruned += 1;
                    cfg_changed = true;
                }
            }
        }

        if cfg_changed {
            self.rebuild_cfg_edges();
            // Prune dead incoming phi entries from newly unreachable predecessors
            for bb in &mut self.blocks {
                let live_preds: BTreeSet<BlockId> = bb.preds.iter().copied().collect();
                for phi in &mut bb.phis {
                    phi.incoming.retain(|(p, _)| live_preds.contains(p));
                }
            }
            self.compute_dominators();
            self.compute_dominance_frontiers();
        }
    }

    // ========================================================================
    // PASS 2: DOMINATOR-SCOPED GLOBAL VALUE NUMBERING / CSE (GVN)
    // ========================================================================

    fn run_gvn(&mut self) {
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        enum GvnKey {
            Int(i128, SsaType),
            Float(u64),
            Bool(bool),
            Bin(BinOp, ValueId, ValueId, SsaType),
            Un(UnaryOp, ValueId, SsaType),
            VecLen(ValueId),
        }

        // Precompute constant integers for algebraic identities (`x + 0`, `x * 1`, etc.)
        let mut const_ints: HashMap<ValueId, i128> = HashMap::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                if let SsaOp::ConstInt(c) = inst.op {
                    const_ints.insert(inst.id, c);
                }
            }
        }

        let mut remap: HashMap<ValueId, ValueId> = HashMap::new();
        let mut gvn_hits = 0usize;

        fn dfs_gvn(
            ssa: &mut SsaFn,
            bb: BlockId,
            table: &mut HashMap<GvnKey, ValueId>,
            const_ints: &HashMap<ValueId, i128>,
            remap: &mut HashMap<ValueId, ValueId>,
            gvn_hits: &mut usize,
        ) {
            let mut inserted_keys: Vec<GvnKey> = Vec::new();

            // Simplify single-incoming or identical-operand phis
            let mut phi_keep = Vec::with_capacity(ssa.blocks[bb].phis.len());
            let old_phis = std::mem::take(&mut ssa.blocks[bb].phis);
            for mut phi in old_phis {
                for (_, v) in &mut phi.incoming {
                    *v = resolve_remap(*v, remap);
                }
                if phi.incoming.len() == 1 {
                    let only = phi.incoming[0].1;
                    if only != phi.id {
                        remap.insert(phi.id, only);
                        continue;
                    }
                } else if !phi.incoming.is_empty() {
                    let first = phi.incoming[0].1;
                    if phi.incoming.iter().all(|(_, v)| *v == first) && first != phi.id {
                        remap.insert(phi.id, first);
                        continue;
                    }
                }
                phi_keep.push(phi);
            }
            ssa.blocks[bb].phis = phi_keep;

            for inst in &mut ssa.blocks[bb].insts {
                inst.op.remap_operands(remap);

                // Algebraic identity simplification before value numbering
                if let SsaOp::BinOp { op, lhs, rhs } = inst.op {
                    let lc = const_ints.get(&lhs).copied();
                    let rc = const_ints.get(&rhs).copied();
                    let simplified = match (op, lc, rc) {
                        (BinOp::Add | BinOp::WrapAdd, _, Some(0))
                        | (BinOp::Sub | BinOp::WrapSub, _, Some(0)) => Some(SsaOp::Copy(lhs)),
                        (BinOp::Add | BinOp::WrapAdd, Some(0), _) => Some(SsaOp::Copy(rhs)),
                        (BinOp::Mul | BinOp::WrapMul, _, Some(1)) => Some(SsaOp::Copy(lhs)),
                        (BinOp::Mul | BinOp::WrapMul, Some(1), _) => Some(SsaOp::Copy(rhs)),
                        (BinOp::Mul | BinOp::WrapMul, _, Some(0))
                        | (BinOp::Mul | BinOp::WrapMul, Some(0), _) => Some(SsaOp::ConstInt(0)),
                        (BinOp::BitXor, _, _) if lhs == rhs => Some(SsaOp::ConstInt(0)),
                        (BinOp::Sub | BinOp::WrapSub, _, _) if lhs == rhs => {
                            Some(SsaOp::ConstInt(0))
                        }
                        (BinOp::BitAnd, _, _) | (BinOp::BitOr, _, _) if lhs == rhs => {
                            Some(SsaOp::Copy(lhs))
                        }
                        _ => None,
                    };
                    if let Some(new_op) = simplified {
                        inst.op = new_op;
                        *gvn_hits += 1;
                    }
                }

                if let SsaOp::Copy(src) = inst.op {
                    remap.insert(inst.id, resolve_remap(src, remap));
                    continue;
                }

                let key = match &inst.op {
                    SsaOp::ConstInt(c) => Some(GvnKey::Int(*c, inst.ty.clone())),
                    SsaOp::ConstFloat(f) => Some(GvnKey::Float(f.to_bits())),
                    SsaOp::ConstBool(b) => Some(GvnKey::Bool(*b)),
                    SsaOp::BinOp { op, lhs, rhs } if !matches!(op, BinOp::Div | BinOp::Mod) => {
                        let (a, b) = if matches!(
                            op,
                            BinOp::Add
                                | BinOp::WrapAdd
                                | BinOp::Mul
                                | BinOp::WrapMul
                                | BinOp::BitAnd
                                | BinOp::BitOr
                                | BinOp::BitXor
                                | BinOp::Eq
                                | BinOp::Ne
                        ) && lhs > rhs
                        {
                            (*rhs, *lhs)
                        } else {
                            (*lhs, *rhs)
                        };
                        Some(GvnKey::Bin(*op, a, b, inst.ty.clone()))
                    }
                    SsaOp::UnaryOp { op, val } => Some(GvnKey::Un(*op, *val, inst.ty.clone())),
                    SsaOp::VecLen { vec_val, .. } => Some(GvnKey::VecLen(*vec_val)),
                    _ => None,
                };

                if let Some(k) = key {
                    let is_nontrivial =
                        !matches!(k, GvnKey::Int(_, _) | GvnKey::Float(_) | GvnKey::Bool(_));
                    if let Some(&prev_id) = table.get(&k) {
                        remap.insert(inst.id, prev_id);
                        inst.op = SsaOp::Copy(prev_id);
                        if is_nontrivial {
                            *gvn_hits += 1;
                        }
                    } else {
                        table.insert(k.clone(), inst.id);
                        inserted_keys.push(k);
                    }
                }
            }

            match &mut ssa.blocks[bb].term {
                Terminator::Branch { cond, .. } => *cond = resolve_remap(*cond, remap),
                Terminator::Return(Some(v)) => *v = resolve_remap(*v, remap),
                _ => {}
            }

            let children = ssa.dom_children[bb].clone();
            for c in children {
                dfs_gvn(ssa, c, table, const_ints, remap, gvn_hits);
            }

            for k in inserted_keys {
                table.remove(&k);
            }
        }

        let mut table = HashMap::new();
        dfs_gvn(
            self,
            self.entry,
            &mut table,
            &const_ints,
            &mut remap,
            &mut gvn_hits,
        );

        // Patch phi operands across all blocks after dominator DFS
        for bb in &mut self.blocks {
            for phi in &mut bb.phis {
                for (_, v) in &mut phi.incoming {
                    *v = resolve_remap(*v, &remap);
                }
            }
        }
        remap_region_vals(&mut self.region, &remap);
        self.stats.gvn_eliminated += gvn_hits;
    }

    // ========================================================================
    // PASS 3: NATURAL LOOP DETECTION & LOOP-INVARIANT CODE MOTION (LICM)
    // ========================================================================

    pub fn detect_natural_loops(&self) -> Vec<(BlockId, BlockId, BTreeSet<BlockId>)> {
        let mut loops = Vec::new();
        for bb in &self.blocks {
            for &succ in &bb.succs {
                if self.dominates(succ, bb.id) {
                    // Back-edge: bb.id -> succ (header = succ)
                    let mut body = BTreeSet::new();
                    body.insert(succ);
                    let mut stack = Vec::new();
                    if body.insert(bb.id) {
                        stack.push(bb.id);
                    }
                    while let Some(cur) = stack.pop() {
                        for &p in &self.blocks[cur].preds {
                            if body.insert(p) {
                                stack.push(p);
                            }
                        }
                    }
                    // Find unique preheader outside the loop
                    let outside_preds: Vec<BlockId> = self.blocks[succ]
                        .preds
                        .iter()
                        .copied()
                        .filter(|p| !body.contains(p))
                        .collect();
                    if outside_preds.len() == 1 {
                        loops.push((outside_preds[0], succ, body));
                    }
                }
            }
        }
        loops
    }

    fn run_licm(&mut self) {
        let loops = self.detect_natural_loops();
        for (preheader, header, loop_blocks) in loops {
            // Collect resized vecs inside loop so VecLen is only hoisted when safe
            let mut resized_vecs: BTreeSet<String> = BTreeSet::new();
            for &lb in &loop_blocks {
                for inst in &self.blocks[lb].insts {
                    if let SsaOp::MethodCall {
                        receiver_name,
                        method,
                        ..
                    } = &inst.op
                    {
                        if matches!(method.as_str(), "push" | "pop") {
                            resized_vecs.insert(receiver_name.clone());
                        }
                    }
                }
            }

            loop {
                let mut loop_defs: BTreeSet<ValueId> = BTreeSet::new();
                for &lb in &loop_blocks {
                    for phi in &self.blocks[lb].phis {
                        loop_defs.insert(phi.id);
                    }
                    for inst in &self.blocks[lb].insts {
                        loop_defs.insert(inst.id);
                    }
                }

                let mut hoisted_any = false;
                let lb_vec: Vec<BlockId> = loop_blocks.iter().copied().collect();
                for lb in lb_vec {
                    if lb == header {
                        continue; // Keep header compare/cond in header!
                    }
                    let mut keep = Vec::with_capacity(self.blocks[lb].insts.len());
                    let old = std::mem::take(&mut self.blocks[lb].insts);
                    for inst in old {
                        let safe_op = match &inst.op {
                            SsaOp::VecLen { vec_name, .. } => !resized_vecs.contains(vec_name),
                            other => other.is_hoistable_pure(),
                        };
                        let nontrivial = !matches!(
                            inst.op,
                            SsaOp::ConstInt(_)
                                | SsaOp::ConstFloat(_)
                                | SsaOp::ConstBool(_)
                                | SsaOp::ConstStr(_)
                                | SsaOp::Copy(_)
                        );
                        let all_ops_outside =
                            inst.op.operands().iter().all(|op| !loop_defs.contains(op));
                        let is_const = matches!(
                            inst.op,
                            SsaOp::ConstInt(_)
                                | SsaOp::ConstFloat(_)
                                | SsaOp::ConstBool(_)
                                | SsaOp::ConstStr(_)
                        );
                        if safe_op && (nontrivial || is_const) && all_ops_outside {
                            self.blocks[preheader].insts.push(inst);
                            if nontrivial {
                                self.stats.licm_hoisted += 1;
                            }
                            hoisted_any = true;
                        } else {
                            keep.push(inst);
                        }
                    }
                    self.blocks[lb].insts = keep;
                }
                if !hoisted_any {
                    break;
                }
            }
        }
    }

    // ========================================================================
    // PASS 4: SSA INDUCTION-VARIABLE BOUNDS-CHECK ELIMINATION
    // ========================================================================

    fn run_ssa_bounds_elision(&mut self) {
        let loops = self.detect_natural_loops();
        // Map ValueId -> SsaOp for quick lookup
        let mut def_ops: HashMap<ValueId, SsaOp> = HashMap::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                def_ops.insert(inst.id, inst.op.clone());
            }
        }

        for (_preheader, header, loop_blocks) in loops {
            // Check header terminator: `br cond` where `cond = Lt(iv_phi, VecLen(v))`
            let bound_vec: Option<(ValueId, String)> = if let Terminator::Branch { cond, .. } =
                self.blocks[header].term
            {
                if let Some(SsaOp::BinOp {
                    op: BinOp::Lt,
                    lhs,
                    rhs,
                }) = def_ops.get(&cond)
                {
                    if let Some(SsaOp::VecLen { vec_name, .. }) = def_ops.get(rhs) {
                        // Verify `lhs` is a header phi initialized to 0 and incremented by 1
                        let is_zero_to_len_iv = self.blocks[header].phis.iter().any(|phi| {
                            if phi.id != *lhs {
                                return false;
                            }
                            let mut has_zero = false;
                            let mut has_step1 = false;
                            for &(pred, v) in &phi.incoming {
                                if !loop_blocks.contains(&pred) {
                                    if matches!(def_ops.get(&v), Some(SsaOp::ConstInt(0))) {
                                        has_zero = true;
                                    }
                                } else if let Some(SsaOp::BinOp {
                                    op: BinOp::Add,
                                    lhs: a,
                                    rhs: b,
                                }) = def_ops.get(&v)
                                {
                                    if (*a == phi.id
                                        && matches!(def_ops.get(b), Some(SsaOp::ConstInt(1))))
                                        || (*b == phi.id
                                            && matches!(def_ops.get(a), Some(SsaOp::ConstInt(1))))
                                    {
                                        has_step1 = true;
                                    }
                                }
                            }
                            has_zero && has_step1
                        });
                        if is_zero_to_len_iv {
                            Some((*lhs, vec_name.clone()))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            let Some((iv_id, vname)) = bound_vec else {
                continue;
            };

            // Ensure `vname` is NOT resized inside the loop
            let resized = loop_blocks.iter().any(|&lb| {
                self.blocks[lb].insts.iter().any(|i| {
                    matches!(
                        &i.op,
                        SsaOp::MethodCall { receiver_name, method, .. }
                            if receiver_name == &vname && matches!(method.as_str(), "push" | "pop")
                    )
                })
            });
            if resized {
                continue;
            }

            // Mark all VecGet / VecSet on `(vname, iv_id)` inside the loop as unchecked!
            for &lb in &loop_blocks {
                for inst in &mut self.blocks[lb].insts {
                    match &mut inst.op {
                        SsaOp::VecGet {
                            vec_name,
                            idx,
                            unchecked,
                            ..
                        } if vec_name == &vname && *idx == iv_id && !*unchecked => {
                            *unchecked = true;
                            self.stats.bounds_elided += 1;
                        }
                        SsaOp::VecSet {
                            vec_name,
                            idx,
                            unchecked,
                            ..
                        } if vec_name == &vname && *idx == iv_id && !*unchecked => {
                            *unchecked = true;
                            self.stats.bounds_elided += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    // ========================================================================
    // PASS 5: COPY PROPAGATION & REVERSE MARK-SWEEP SSA DCE
    // ========================================================================

    fn run_copy_prop_and_dce(&mut self) {
        // 1. Copy propagation
        let mut copies: HashMap<ValueId, ValueId> = HashMap::new();
        for bb in &self.blocks {
            for inst in &bb.insts {
                if let SsaOp::Copy(src) = inst.op {
                    copies.insert(inst.id, src);
                }
            }
        }
        if !copies.is_empty() {
            for bb in &mut self.blocks {
                for phi in &mut bb.phis {
                    for (_, v) in &mut phi.incoming {
                        *v = resolve_remap(*v, &copies);
                    }
                }
                for inst in &mut bb.insts {
                    inst.op.remap_operands(&copies);
                }
                match &mut bb.term {
                    Terminator::Branch { cond, .. } => *cond = resolve_remap(*cond, &copies),
                    Terminator::Return(Some(v)) => *v = resolve_remap(*v, &copies),
                    _ => {}
                }
            }
            remap_region_vals(&mut self.region, &copies);
        }

        // 2. Mark-sweep DCE starting from side-effecting roots & terminators!
        let mut def_operands: HashMap<ValueId, Vec<ValueId>> = HashMap::new();
        let mut live: BTreeSet<ValueId> = BTreeSet::new();
        let mut worklist: VecDeque<ValueId> = VecDeque::new();

        // Keep ForRange start/end/iv roots live
        collect_region_roots(&self.region, &mut live, &mut worklist);

        for bb in &self.blocks {
            if bb.id != self.entry && bb.preds.is_empty() {
                continue;
            }
            for phi in &bb.phis {
                def_operands.insert(phi.id, phi.incoming.iter().map(|(_, v)| *v).collect());
            }
            for inst in &bb.insts {
                def_operands.insert(inst.id, inst.op.operands());
                if (!inst.op.is_pure() || matches!(inst.op, SsaOp::Param(_, _)))
                    && live.insert(inst.id)
                {
                    worklist.push_back(inst.id);
                }
            }
            match bb.term {
                Terminator::Branch { cond, .. } => {
                    if live.insert(cond) {
                        worklist.push_back(cond);
                    }
                }
                Terminator::Return(Some(v)) => {
                    if live.insert(v) {
                        worklist.push_back(v);
                    }
                }
                _ => {}
            }
        }

        while let Some(v) = worklist.pop_front() {
            if let Some(ops) = def_operands.get(&v) {
                for &op in ops {
                    if live.insert(op) {
                        worklist.push_back(op);
                    }
                }
            }
        }

        for bb in &mut self.blocks {
            if bb.id != self.entry && bb.preds.is_empty() {
                continue;
            }
            let p_before = bb.phis.len();
            bb.phis.retain(|p| live.contains(&p.id));
            let i_before = bb.insts.len();
            let mut removed_nontrivial = 0usize;
            bb.insts.retain(|inst| {
                let keep = live.contains(&inst.id);
                if !keep
                    && !matches!(
                        inst.op,
                        SsaOp::ConstInt(_)
                            | SsaOp::ConstFloat(_)
                            | SsaOp::ConstBool(_)
                            | SsaOp::ConstStr(_)
                            | SsaOp::Copy(_)
                    )
                {
                    removed_nontrivial += 1;
                }
                keep
            });
            let _ = (p_before, i_before);
            self.stats.dce_removed += removed_nontrivial;
        }
    }

    // ========================================================================
    // PASS 5b: BRANCHLESS IF-CONVERSION (`Select` -> ARM64 CSEL / x86_64 CMOV)
    // ========================================================================

    /// Flatten pure, trap-free diamond & triangle `if` CFGs into branchless `SsaOp::Select`,
    /// eliminating branch mispredictions in binary search, heapsort, and bitwise CRC loops!
    pub fn if_convert_diamonds(&mut self) {
        fn is_speculable_inst(inst: &SsaInst) -> bool {
            match &inst.op {
                SsaOp::ConstInt(_)
                | SsaOp::ConstFloat(_)
                | SsaOp::ConstBool(_)
                | SsaOp::Copy(_)
                | SsaOp::UnaryOp { .. }
                | SsaOp::Select { .. }
                | SsaOp::Crc32Byte { .. } => true,
                SsaOp::BinOp { op, .. } => !matches!(op, BinOp::Div | BinOp::Mod),
                _ => false,
            }
        }

        for _iter in 0..32 {
            let mut changed = false;
            let rpo = self.compute_rpo();
            for &cond_bb in &rpo {
                let Terminator::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } = self.blocks[cond_bb].term
                else {
                    continue;
                };
                if then_bb == else_bb || then_bb == cond_bb || else_bb == cond_bb {
                    continue;
                }

                // Case 1: Full diamond `cond_bb -> (then_bb, else_bb) -> merge_bb`
                let full_diamond = match (self.blocks[then_bb].term, self.blocks[else_bb].term) {
                    (Terminator::Jump(m1), Terminator::Jump(m2))
                        if m1 == m2
                            && m1 != cond_bb
                            && m1 != then_bb
                            && m1 != else_bb
                            && self.blocks[then_bb].preds == [cond_bb]
                            && self.blocks[else_bb].preds == [cond_bb]
                            && self.blocks[then_bb].phis.is_empty()
                            && self.blocks[else_bb].phis.is_empty()
                            && self.blocks[m1].preds.len() == 2
                            && self.blocks[m1].preds.contains(&then_bb)
                            && self.blocks[m1].preds.contains(&else_bb)
                            && self.blocks[then_bb].insts.len() <= 6
                            && self.blocks[else_bb].insts.len() <= 6
                            && self.blocks[then_bb].insts.iter().all(is_speculable_inst)
                            && self.blocks[else_bb].insts.iter().all(is_speculable_inst) =>
                    {
                        Some(m1)
                    }
                    _ => None,
                };

                if let Some(merge_bb) = full_diamond {
                    let then_insts = std::mem::take(&mut self.blocks[then_bb].insts);
                    let else_insts = std::mem::take(&mut self.blocks[else_bb].insts);
                    let merge_phis = std::mem::take(&mut self.blocks[merge_bb].phis);
                    let merge_insts = std::mem::take(&mut self.blocks[merge_bb].insts);
                    let merge_term = self.blocks[merge_bb].term;

                    let sp = self.blocks[cond_bb]
                        .insts
                        .last()
                        .map(|i| i.span)
                        .unwrap_or_default();
                    self.blocks[cond_bb].insts.extend(then_insts);
                    self.blocks[cond_bb].insts.extend(else_insts);
                    for phi in merge_phis {
                        let tv = phi
                            .incoming
                            .iter()
                            .find(|(p, _)| *p == then_bb)
                            .map(|(_, v)| *v);
                        let ev = phi
                            .incoming
                            .iter()
                            .find(|(p, _)| *p == else_bb)
                            .map(|(_, v)| *v);
                        if let (Some(then_val), Some(else_val)) = (tv, ev) {
                            let op = if then_val == else_val {
                                SsaOp::Copy(then_val)
                            } else {
                                SsaOp::Select {
                                    cond,
                                    then_val,
                                    else_val,
                                }
                            };
                            self.blocks[cond_bb].insts.push(SsaInst {
                                id: phi.id,
                                ty: phi.ty,
                                op,
                                span: sp,
                            });
                        }
                    }
                    self.blocks[cond_bb].insts.extend(merge_insts);
                    self.blocks[cond_bb].term = merge_term;

                    // Redirect any successor Phi incoming edge referencing `merge_bb` -> `cond_bb`
                    for bb in &mut self.blocks {
                        for phi in &mut bb.phis {
                            for (p, _) in &mut phi.incoming {
                                if *p == merge_bb {
                                    *p = cond_bb;
                                }
                            }
                        }
                    }
                    self.blocks[then_bb].term = Terminator::Unreachable;
                    self.blocks[else_bb].term = Terminator::Unreachable;
                    self.blocks[merge_bb].term = Terminator::Unreachable;
                    self.rebuild_cfg_edges();
                    self.compute_dominators();
                    changed = true;
                    break;
                }

                // Case 2a: Triangle `cond_bb -> then_bb -> else_bb` (and `cond_bb -> else_bb`)
                let tri_then = matches!(self.blocks[then_bb].term, Terminator::Jump(m) if m == else_bb)
                    && self.blocks[then_bb].preds == [cond_bb]
                    && self.blocks[then_bb].phis.is_empty()
                    && self.blocks[else_bb].preds.len() == 2
                    && self.blocks[else_bb].preds.contains(&cond_bb)
                    && self.blocks[else_bb].preds.contains(&then_bb)
                    && self.blocks[then_bb].insts.len() <= 6
                    && self.blocks[then_bb].insts.iter().all(is_speculable_inst);

                if tri_then {
                    let merge_bb = else_bb;
                    let then_insts = std::mem::take(&mut self.blocks[then_bb].insts);
                    let merge_phis = std::mem::take(&mut self.blocks[merge_bb].phis);
                    let merge_insts = std::mem::take(&mut self.blocks[merge_bb].insts);
                    let merge_term = self.blocks[merge_bb].term;

                    let sp = self.blocks[cond_bb]
                        .insts
                        .last()
                        .map(|i| i.span)
                        .unwrap_or_default();
                    self.blocks[cond_bb].insts.extend(then_insts);
                    for phi in merge_phis {
                        let tv = phi
                            .incoming
                            .iter()
                            .find(|(p, _)| *p == then_bb)
                            .map(|(_, v)| *v);
                        let ev = phi
                            .incoming
                            .iter()
                            .find(|(p, _)| *p == cond_bb)
                            .map(|(_, v)| *v);
                        if let (Some(then_val), Some(else_val)) = (tv, ev) {
                            let op = if then_val == else_val {
                                SsaOp::Copy(then_val)
                            } else {
                                SsaOp::Select {
                                    cond,
                                    then_val,
                                    else_val,
                                }
                            };
                            self.blocks[cond_bb].insts.push(SsaInst {
                                id: phi.id,
                                ty: phi.ty,
                                op,
                                span: sp,
                            });
                        }
                    }
                    self.blocks[cond_bb].insts.extend(merge_insts);
                    self.blocks[cond_bb].term = merge_term;

                    for bb in &mut self.blocks {
                        for phi in &mut bb.phis {
                            for (p, _) in &mut phi.incoming {
                                if *p == merge_bb {
                                    *p = cond_bb;
                                }
                            }
                        }
                    }
                    self.blocks[then_bb].term = Terminator::Unreachable;
                    self.blocks[merge_bb].term = Terminator::Unreachable;
                    self.rebuild_cfg_edges();
                    self.compute_dominators();
                    changed = true;
                    break;
                }
            }
            if !changed {
                break;
            }
        }
    }

    // ========================================================================
    // PASS 5c: HARDWARE IEEE 802.3 CRC32 LOOP-IDIOM RECOGNITION (`CRC32B`)
    // ========================================================================

    /// Recognize canonical 8-iteration IEEE 802.3 (`0xEDB88320`) bitwise CRC32 loops
    /// on provably 32-bit values and replace them with a single `SsaOp::Crc32Byte`!
    pub fn recognize_crc32_idioms(&mut self) {
        const IEEE_POLY: i128 = 0xEDB8_8320;
        let rpo = self.compute_rpo();

        let mut inst_map: HashMap<ValueId, SsaOp> = HashMap::new();
        let mut phi_map: HashMap<ValueId, Vec<ValueId>> = HashMap::new();
        let mut const_ints: HashMap<ValueId, i128> = HashMap::new();
        for &bid in &rpo {
            for p in &self.blocks[bid].phis {
                phi_map.insert(p.id, p.incoming.iter().map(|(_, v)| *v).collect());
            }
            for inst in &self.blocks[bid].insts {
                inst_map.insert(inst.id, inst.op.clone());
                if let SsaOp::ConstInt(c) = inst.op {
                    const_ints.insert(inst.id, c);
                }
            }
        }

        // Greatest-fixpoint proof that a value is strictly <= 0xFFFF_FFFF (upper 32 bits == 0)
        fn is_u32_bounded(
            v: ValueId,
            inst_map: &HashMap<ValueId, SsaOp>,
            phi_map: &HashMap<ValueId, Vec<ValueId>>,
            const_ints: &HashMap<ValueId, i128>,
            crc_loop_phi: ValueId,
            visiting: &mut BTreeSet<ValueId>,
        ) -> bool {
            if v == crc_loop_phi {
                return true;
            }
            if !visiting.insert(v) {
                return true; // cycle fixed-point assumption
            }
            let res = if let Some(&c) = const_ints.get(&v) {
                (0..=0xFFFF_FFFFi128).contains(&c)
            } else if let Some(incomings) = phi_map.get(&v) {
                !incomings.is_empty()
                    && incomings.iter().all(|&iv| {
                        is_u32_bounded(iv, inst_map, phi_map, const_ints, crc_loop_phi, visiting)
                    })
            } else if let Some(op) = inst_map.get(&v) {
                match op {
                    SsaOp::Copy(s) => {
                        is_u32_bounded(*s, inst_map, phi_map, const_ints, crc_loop_phi, visiting)
                    }
                    SsaOp::Crc32Byte { .. } => true,
                    SsaOp::BinOp {
                        op: BinOp::BitAnd,
                        lhs,
                        rhs,
                    } => {
                        is_u32_bounded(*lhs, inst_map, phi_map, const_ints, crc_loop_phi, visiting)
                            || is_u32_bounded(
                                *rhs,
                                inst_map,
                                phi_map,
                                const_ints,
                                crc_loop_phi,
                                visiting,
                            )
                    }
                    SsaOp::BinOp {
                        op: BinOp::BitXor | BinOp::BitOr,
                        lhs,
                        rhs,
                    } => {
                        is_u32_bounded(*lhs, inst_map, phi_map, const_ints, crc_loop_phi, visiting)
                            && is_u32_bounded(
                                *rhs,
                                inst_map,
                                phi_map,
                                const_ints,
                                crc_loop_phi,
                                visiting,
                            )
                    }
                    SsaOp::BinOp {
                        op: BinOp::Shr,
                        lhs,
                        rhs,
                    } => {
                        const_ints.get(rhs).is_some_and(|&k| k >= 32)
                            || is_u32_bounded(
                                *lhs,
                                inst_map,
                                phi_map,
                                const_ints,
                                crc_loop_phi,
                                visiting,
                            )
                    }
                    SsaOp::Select {
                        then_val, else_val, ..
                    } => {
                        is_u32_bounded(
                            *then_val,
                            inst_map,
                            phi_map,
                            const_ints,
                            crc_loop_phi,
                            visiting,
                        ) && is_u32_bounded(
                            *else_val,
                            inst_map,
                            phi_map,
                            const_ints,
                            crc_loop_phi,
                            visiting,
                        )
                    }
                    _ => false,
                }
            } else {
                false
            };
            visiting.remove(&v);
            res
        }

        let mut rewrites: Vec<(BlockId, BlockId, BlockId, ValueId, ValueId)> = Vec::new();
        for &hdr in &rpo {
            if self.blocks[hdr].preds.len() != 2 || self.blocks[hdr].phis.len() != 2 {
                continue;
            }
            let Terminator::Branch {
                cond,
                then_bb: body,
                else_bb: exit,
            } = self.blocks[hdr].term
            else {
                continue;
            };
            if body == hdr || exit == hdr || body == exit {
                continue;
            }
            if self.blocks[body].preds != [hdr]
                || !self.blocks[body].phis.is_empty()
                || self.blocks[body].term != Terminator::Jump(hdr)
            {
                continue;
            }
            if !self.blocks[hdr].preds.contains(&body) {
                continue;
            }
            let Some(&pre) = self.blocks[hdr].preds.iter().find(|&&p| p != body) else {
                continue;
            };
            let Some(SsaOp::BinOp {
                op: BinOp::Lt,
                lhs: iv_id,
                rhs: lim_id,
            }) = inst_map.get(&cond)
            else {
                continue;
            };
            if const_ints.get(lim_id) != Some(&8) {
                continue;
            }
            let Some(bit_phi) = self.blocks[hdr].phis.iter().find(|p| p.id == *iv_id) else {
                continue;
            };
            let Some(crc_phi) = self.blocks[hdr].phis.iter().find(|p| p.id != *iv_id) else {
                continue;
            };
            let bit_init = bit_phi
                .incoming
                .iter()
                .find(|(p, _)| *p == pre)
                .map(|(_, v)| *v);
            let bit_next = bit_phi
                .incoming
                .iter()
                .find(|(p, _)| *p == body)
                .map(|(_, v)| *v);
            let Some(crc_init) = crc_phi
                .incoming
                .iter()
                .find(|(p, _)| *p == pre)
                .map(|(_, v)| *v)
            else {
                continue;
            };
            let Some(crc_next) = crc_phi
                .incoming
                .iter()
                .find(|(p, _)| *p == body)
                .map(|(_, v)| *v)
            else {
                continue;
            };
            if bit_init.and_then(|v| const_ints.get(&v)) != Some(&0) {
                continue;
            }
            // Verify `bit_next == bit_phi + 1`
            let bit_step_ok = bit_next.is_some_and(|bn| {
                matches!(
                    inst_map.get(&bn),
                    Some(SsaOp::BinOp {
                        op: BinOp::Add | BinOp::WrapAdd,
                        lhs,
                        rhs
                    }) if (*lhs == bit_phi.id && const_ints.get(rhs) == Some(&1))
                        || (*rhs == bit_phi.id && const_ints.get(lhs) == Some(&1))
                )
            });
            if !bit_step_ok {
                continue;
            }
            // Verify no side effects in body and no external uses of body insts or bit_phi
            if self.blocks[body].insts.iter().any(|i| !i.op.is_pure()) {
                continue;
            }
            let mut internal_defs: BTreeSet<ValueId> =
                self.blocks[body].insts.iter().map(|i| i.id).collect();
            internal_defs.insert(bit_phi.id);
            let mut leaked = false;
            for &b in &rpo {
                if b == hdr || b == body {
                    continue;
                }
                for p in &self.blocks[b].phis {
                    if p.incoming.iter().any(|(_, v)| internal_defs.contains(v)) {
                        leaked = true;
                    }
                }
                for i in &self.blocks[b].insts {
                    if i.op.operands().iter().any(|v| internal_defs.contains(v)) {
                        leaked = true;
                    }
                }
                match self.blocks[b].term {
                    Terminator::Branch { cond: c, .. } if internal_defs.contains(&c) => {
                        leaked = true
                    }
                    Terminator::Return(Some(v)) if internal_defs.contains(&v) => leaked = true,
                    _ => {}
                }
            }
            if leaked {
                continue;
            }

            // Match `crc_next == select(cond, (crc >> 1) ^ 0xEDB88320, crc >> 1)`
            let Some(SsaOp::Select {
                cond: sc,
                then_val,
                else_val,
            }) = inst_map.get(&crc_next)
            else {
                continue;
            };
            let is_shr1 = |v: ValueId| -> bool {
                matches!(
                    inst_map.get(&v),
                    Some(SsaOp::BinOp {
                        op: BinOp::Shr,
                        lhs,
                        rhs
                    }) if *lhs == crc_phi.id && const_ints.get(rhs) == Some(&1)
                )
            };
            let is_shr1_xor_poly = |v: ValueId| -> bool {
                matches!(
                    inst_map.get(&v),
                    Some(SsaOp::BinOp {
                        op: BinOp::BitXor,
                        lhs,
                        rhs
                    }) if (is_shr1(*lhs) && const_ints.get(rhs) == Some(&IEEE_POLY))
                        || (is_shr1(*rhs) && const_ints.get(lhs) == Some(&IEEE_POLY))
                )
            };
            let is_lsb = |v: ValueId| -> bool {
                matches!(
                    inst_map.get(&v),
                    Some(SsaOp::BinOp {
                        op: BinOp::BitAnd,
                        lhs,
                        rhs
                    }) if (*lhs == crc_phi.id && const_ints.get(rhs) == Some(&1))
                        || (*rhs == crc_phi.id && const_ints.get(lhs) == Some(&1))
                )
            };
            let crc_step_ok = match inst_map.get(sc) {
                Some(SsaOp::BinOp {
                    op: BinOp::Ne,
                    lhs,
                    rhs,
                }) if (is_lsb(*lhs) && const_ints.get(rhs) == Some(&0))
                    || (is_lsb(*rhs) && const_ints.get(lhs) == Some(&0)) =>
                {
                    is_shr1_xor_poly(*then_val) && is_shr1(*else_val)
                }
                Some(SsaOp::BinOp {
                    op: BinOp::Eq,
                    lhs,
                    rhs,
                }) if (is_lsb(*lhs) && const_ints.get(rhs) == Some(&1))
                    || (is_lsb(*rhs) && const_ints.get(lhs) == Some(&1)) =>
                {
                    is_shr1_xor_poly(*then_val) && is_shr1(*else_val)
                }
                Some(SsaOp::BinOp {
                    op: BinOp::Eq,
                    lhs,
                    rhs,
                }) if (is_lsb(*lhs) && const_ints.get(rhs) == Some(&0))
                    || (is_lsb(*rhs) && const_ints.get(lhs) == Some(&0)) =>
                {
                    is_shr1(*then_val) && is_shr1_xor_poly(*else_val)
                }
                _ => false,
            };
            if !crc_step_ok {
                continue;
            }
            // Soundness: `crc_init` must fit in 32 bits so hardware `CRC32B` is bit-identical!
            let mut visiting = BTreeSet::new();
            if !is_u32_bounded(
                crc_init,
                &inst_map,
                &phi_map,
                &const_ints,
                crc_phi.id,
                &mut visiting,
            ) {
                continue;
            }
            rewrites.push((hdr, body, exit, crc_phi.id, crc_init));
        }

        if !rewrites.is_empty() {
            for (hdr, body, exit, out_id, crc_init) in rewrites {
                let sp = self.blocks[hdr]
                    .insts
                    .first()
                    .map(|i| i.span)
                    .unwrap_or_default();
                self.blocks[hdr].phis.clear();
                self.blocks[hdr].insts = vec![SsaInst {
                    id: out_id,
                    ty: SsaType::U64,
                    op: SsaOp::Crc32Byte { val: crc_init },
                    span: sp,
                }];
                self.blocks[hdr].term = Terminator::Jump(exit);
                self.blocks[body].phis.clear();
                self.blocks[body].insts.clear();
                self.blocks[body].term = Terminator::Unreachable;
            }
            self.rebuild_cfg_edges();
            self.compute_dominators();
        }
    }

    /// Merge trivial linear jump chains `A -> B` (`B.preds == [A]` and `B.phis.is_empty()`)
    /// so single-block loops become tighter and unlock 4× loop unrolling!
    pub fn merge_linear_blocks(&mut self) {
        loop {
            let mut merged = false;
            let rpo = self.compute_rpo();
            for &a in &rpo {
                let Terminator::Jump(b) = self.blocks[a].term else {
                    continue;
                };
                if a == b || b == self.entry {
                    continue;
                }
                if self.blocks[b].preds == [a] && self.blocks[b].phis.is_empty() {
                    let b_insts = std::mem::take(&mut self.blocks[b].insts);
                    let b_term = self.blocks[b].term;
                    self.blocks[a].insts.extend(b_insts);
                    self.blocks[a].term = b_term;
                    self.blocks[b].term = Terminator::Unreachable;
                    for bb in &mut self.blocks {
                        for phi in &mut bb.phis {
                            for (p, _) in &mut phi.incoming {
                                if *p == b {
                                    *p = a;
                                }
                            }
                        }
                    }
                    self.rebuild_cfg_edges();
                    self.compute_dominators();
                    merged = true;
                    break;
                }
            }
            if !merged {
                break;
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

// ============================================================================
// STRUCTURED DE-SSA RECONSTRUCTION (100% SOUND PARALLEL-COPY LOWERING)
// ============================================================================

fn reconstruct_ast_from_ssa(ssa: &SsaFn, fn_span: Span) -> Option<Block> {
    // Map every ValueId -> AST variable name (params keep original name; phis & insts get clean SSA names)
    let mut val_names: HashMap<ValueId, String> = HashMap::new();
    let mut const_vals: HashMap<ValueId, Expr> = HashMap::new();
    let mut phi_var_name: HashMap<ValueId, String> = HashMap::new();

    for (pname, _, pid) in &ssa.params {
        val_names.insert(*pid, pname.clone());
    }
    for bb in &ssa.blocks {
        for phi in &bb.phis {
            let name = format!("__ssa_phi_{}", phi.id);
            phi_var_name.insert(phi.id, name.clone());
            val_names.insert(phi.id, name);
        }
        for inst in &bb.insts {
            match &inst.op {
                SsaOp::Param(_, pname) => {
                    val_names.insert(inst.id, pname.clone());
                }
                SsaOp::ConstInt(c) => {
                    const_vals.insert(inst.id, Expr::IntLit(*c, inst.span));
                }
                SsaOp::ConstFloat(f) => {
                    const_vals.insert(inst.id, Expr::FloatLit(f.to_bits(), inst.span));
                }
                SsaOp::ConstBool(b) => {
                    const_vals.insert(inst.id, Expr::BoolLit(*b, inst.span));
                }
                SsaOp::ConstStr(s) => {
                    const_vals.insert(inst.id, Expr::StrLit(s.clone(), inst.span));
                }
                _ => {
                    val_names.insert(inst.id, format!("__ssa_v{}", inst.id));
                }
            }
        }
    }

    // Bind `ForRange` IV phi directly to its original loop var name!
    bind_for_iv_names(&ssa.region, &mut val_names);

    let mut stmts: Vec<Stmt> = Vec::new();
    let mut emitted_blocks: BTreeSet<BlockId> = BTreeSet::new();
    let mut phi_declared: BTreeSet<ValueId> = BTreeSet::new();
    let mut tmp_counter = 0usize;

    // Helper: collect all reachable `PhiNode`s (except ForRange IV phis) so we pre-declare
    // their mutable slots at function entry with safe zero defaults (dominates every block!).
    let mut for_iv_phis = BTreeSet::new();
    collect_for_iv_phis(&ssa.region, &mut for_iv_phis);

    let reachable: BTreeSet<BlockId> = ssa.compute_rpo().into_iter().collect();
    for &bid in &reachable {
        for phi in &ssa.blocks[bid].phis {
            if for_iv_phis.contains(&phi.id) {
                continue;
            }
            if phi_declared.insert(phi.id) {
                let pname = phi_var_name[&phi.id].clone();
                let zero = match phi.ty {
                    SsaType::F64 => Expr::FloatLit(0.0f64.to_bits(), fn_span),
                    SsaType::Bool => Expr::BoolLit(false, fn_span),
                    SsaType::Str => Expr::StrLit(String::new(), fn_span),
                    SsaType::Ptr(_) => {
                        // A pointer phi is rare; bail safely so we never emit an uninitialized ptr!
                        return None;
                    }
                    _ => Expr::IntLit(0, fn_span),
                };
                stmts.push(Stmt::Let {
                    mutable: true,
                    name: pname,
                    ty: Some(phi.ty.to_type_expr()),
                    value: zero,
                    span: fn_span,
                });
            }
        }
    }

    let ctx = ReconstructCtx {
        ssa,
        val_names: &val_names,
        const_vals: &const_vals,
        phi_var_name: &phi_var_name,
        for_iv_phis: &for_iv_phis,
        fn_span,
    };

    let mut ret_val: Option<Expr> = None;
    emit_region(
        &ssa.region,
        &ctx,
        &mut stmts,
        &mut emitted_blocks,
        &mut ret_val,
        &mut tmp_counter,
    )?;

    Some(Block {
        stmts,
        tail: ret_val.map(Box::new),
        span: fn_span,
    })
}

struct ReconstructCtx<'a> {
    ssa: &'a SsaFn,
    val_names: &'a HashMap<ValueId, String>,
    const_vals: &'a HashMap<ValueId, Expr>,
    phi_var_name: &'a HashMap<ValueId, String>,
    for_iv_phis: &'a BTreeSet<ValueId>,
    fn_span: Span,
}

impl<'a> ReconstructCtx<'a> {
    fn val_expr(&self, id: ValueId) -> Option<Expr> {
        if let Some(c) = self.const_vals.get(&id) {
            return Some(c.clone());
        }
        self.val_names
            .get(&id)
            .map(|n| Expr::Var(n.clone(), self.fn_span))
    }

    fn emit_bb_insts(
        &self,
        bb_id: BlockId,
        skip_ids: &BTreeSet<ValueId>,
        out: &mut Vec<Stmt>,
        emitted_blocks: &mut BTreeSet<BlockId>,
    ) -> Option<()> {
        if !emitted_blocks.insert(bb_id) {
            return Some(());
        }
        let bb = &self.ssa.blocks[bb_id];
        for inst in &bb.insts {
            if skip_ids.contains(&inst.id) {
                continue;
            }
            match &inst.op {
                SsaOp::Param(_, _)
                | SsaOp::ConstInt(_)
                | SsaOp::ConstFloat(_)
                | SsaOp::ConstBool(_)
                | SsaOp::ConstStr(_) => continue,
                SsaOp::Copy(src) => {
                    let rhs = self.val_expr(*src)?;
                    let dst = self.val_names.get(&inst.id)?.clone();
                    out.push(Stmt::Let {
                        mutable: false,
                        name: dst,
                        ty: Some(inst.ty.to_type_expr()),
                        value: rhs,
                        span: inst.span,
                    });
                }
                SsaOp::UnaryOp { op, val } => {
                    let v = self.val_expr(*val)?;
                    let dst = self.val_names.get(&inst.id)?.clone();
                    out.push(Stmt::Let {
                        mutable: false,
                        name: dst,
                        ty: Some(inst.ty.to_type_expr()),
                        value: Expr::Unary {
                            op: *op,
                            expr: Box::new(v),
                            span: inst.span,
                        },
                        span: inst.span,
                    });
                }
                SsaOp::BinOp { op, lhs, rhs } => {
                    let l = self.val_expr(*lhs)?;
                    let r = self.val_expr(*rhs)?;
                    let dst = self.val_names.get(&inst.id)?.clone();
                    out.push(Stmt::Let {
                        mutable: false,
                        name: dst,
                        ty: Some(inst.ty.to_type_expr()),
                        value: Expr::Binary {
                            op: *op,
                            lhs: Box::new(l),
                            rhs: Box::new(r),
                            span: inst.span,
                        },
                        span: inst.span,
                    });
                }
                SsaOp::Call { callee, args, .. } => {
                    let mut cargs = Vec::with_capacity(args.len());
                    for (mode, av) in args {
                        cargs.push(CallArg {
                            mode: *mode,
                            expr: self.val_expr(*av)?,
                            span: inst.span,
                        });
                    }
                    let expr = Expr::Call {
                        callee: callee.clone(),
                        args: cargs,
                        span: inst.span,
                    };
                    if inst.ty == SsaType::Unit {
                        out.push(Stmt::ExprStmt {
                            expr,
                            span: inst.span,
                        });
                    } else {
                        let dst = self.val_names.get(&inst.id)?.clone();
                        out.push(Stmt::Let {
                            mutable: false,
                            name: dst,
                            ty: Some(inst.ty.to_type_expr()),
                            value: expr,
                            span: inst.span,
                        });
                    }
                }
                SsaOp::MethodCall {
                    receiver_val,
                    receiver_name,
                    method,
                    args,
                    ..
                } => {
                    let recv = match receiver_val {
                        Some(rv) => self.val_names.get(rv)?.clone(),
                        None => receiver_name.clone(),
                    };
                    let mut cargs = Vec::with_capacity(args.len());
                    for (mode, av) in args {
                        cargs.push(CallArg {
                            mode: *mode,
                            expr: self.val_expr(*av)?,
                            span: inst.span,
                        });
                    }
                    let expr = Expr::MethodCall {
                        receiver: recv,
                        method: method.clone(),
                        args: cargs,
                        span: inst.span,
                    };
                    if inst.ty == SsaType::Unit {
                        out.push(Stmt::ExprStmt {
                            expr,
                            span: inst.span,
                        });
                    } else {
                        let dst = self.val_names.get(&inst.id)?.clone();
                        out.push(Stmt::Let {
                            mutable: true,
                            name: dst,
                            ty: Some(inst.ty.to_type_expr()),
                            value: expr,
                            span: inst.span,
                        });
                    }
                }
                SsaOp::VecGet {
                    vec_val,
                    idx,
                    unchecked,
                    ..
                } => {
                    let recv = self.val_names.get(vec_val)?.clone();
                    let ix = self.val_expr(*idx)?;
                    let dst = self.val_names.get(&inst.id)?.clone();
                    out.push(Stmt::Let {
                        mutable: false,
                        name: dst,
                        ty: Some(inst.ty.to_type_expr()),
                        value: Expr::MethodCall {
                            receiver: recv,
                            method: if *unchecked {
                                "get_unchecked".into()
                            } else {
                                "get".into()
                            },
                            args: vec![CallArg {
                                mode: ParamMode::Read,
                                expr: ix,
                                span: inst.span,
                            }],
                            span: inst.span,
                        },
                        span: inst.span,
                    });
                }
                SsaOp::VecSet {
                    vec_val,
                    idx,
                    val,
                    unchecked,
                    ..
                } => {
                    let recv = self.val_names.get(vec_val)?.clone();
                    let ix = self.val_expr(*idx)?;
                    let v = self.val_expr(*val)?;
                    out.push(Stmt::ExprStmt {
                        expr: Expr::MethodCall {
                            receiver: recv,
                            method: if *unchecked {
                                "set_unchecked".into()
                            } else {
                                "set".into()
                            },
                            args: vec![
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: ix,
                                    span: inst.span,
                                },
                                CallArg {
                                    mode: ParamMode::Read,
                                    expr: v,
                                    span: inst.span,
                                },
                            ],
                            span: inst.span,
                        },
                        span: inst.span,
                    });
                }
                SsaOp::VecLen { vec_val, .. } => {
                    let recv = self.val_names.get(vec_val)?.clone();
                    let dst = self.val_names.get(&inst.id)?.clone();
                    out.push(Stmt::Let {
                        mutable: false,
                        name: dst,
                        ty: Some(TypeExpr::U64),
                        value: Expr::MethodCall {
                            receiver: recv,
                            method: "len".into(),
                            args: Vec::new(),
                            span: inst.span,
                        },
                        span: inst.span,
                    });
                }
                SsaOp::LoadVar(_)
                | SsaOp::StoreVar(_, _)
                | SsaOp::Select { .. }
                | SsaOp::Crc32Byte { .. } => return None,
            }
        }
        Some(())
    }

    /// Parallel-copy-safe Phi updates along CFG edge `pred_bb -> target_bb`.
    fn emit_phi_copies(
        &self,
        pred_bb: BlockId,
        target_bb: BlockId,
        out: &mut Vec<Stmt>,
        tmp_counter: &mut usize,
    ) -> Option<()> {
        let mut copies: Vec<(String, TypeExpr, Expr)> = Vec::new();
        for phi in &self.ssa.blocks[target_bb].phis {
            if self.for_iv_phis.contains(&phi.id) {
                continue;
            }
            if let Some(&(_, src_v)) = phi.incoming.iter().find(|(p, _)| *p == pred_bb) {
                let dst = self.phi_var_name.get(&phi.id)?.clone();
                let rhs = self.val_expr(src_v)?;
                if !matches!(&rhs, Expr::Var(v, _) if v == &dst) {
                    copies.push((dst, phi.ty.to_type_expr(), rhs));
                }
            }
        }
        if copies.len() <= 1 {
            for (dst, _, rhs) in copies {
                out.push(Stmt::Assign {
                    target: LValue::Var(dst, self.fn_span),
                    op: AssignOp::Assign,
                    value: rhs,
                    span: self.fn_span,
                });
            }
        } else {
            // Parallel copy via staging temps prevents swap clobbering (`a=b; b=a+b`)!
            let mut staged = Vec::with_capacity(copies.len());
            for (dst, ty, rhs) in copies {
                *tmp_counter += 1;
                let t = format!("__ssa_pc_{}", *tmp_counter);
                out.push(Stmt::Let {
                    mutable: false,
                    name: t.clone(),
                    ty: Some(ty),
                    value: rhs,
                    span: self.fn_span,
                });
                staged.push((dst, t));
            }
            for (dst, t) in staged {
                out.push(Stmt::Assign {
                    target: LValue::Var(dst, self.fn_span),
                    op: AssignOp::Assign,
                    value: Expr::Var(t, self.fn_span),
                    span: self.fn_span,
                });
            }
        }
        Some(())
    }
}

fn emit_region(
    r: &Region,
    ctx: &ReconstructCtx<'_>,
    out: &mut Vec<Stmt>,
    emitted_blocks: &mut BTreeSet<BlockId>,
    ret_val: &mut Option<Expr>,
    tmp_counter: &mut usize,
) -> Option<()> {
    let empty_skip = BTreeSet::new();
    match r {
        Region::Block(bid) => {
            ctx.emit_bb_insts(*bid, &empty_skip, out, emitted_blocks)?;
            if let Terminator::Return(Some(v)) = ctx.ssa.blocks[*bid].term {
                *ret_val = Some(ctx.val_expr(v)?);
            }
            Some(())
        }
        Region::Seq(rs) => {
            for sub in rs {
                emit_region(sub, ctx, out, emitted_blocks, ret_val, tmp_counter)?;
            }
            Some(())
        }
        Region::If {
            cond_bb,
            then_entry,
            then_region,
            then_exit,
            else_entry,
            else_region,
            else_exit,
            merge_bb,
        } => {
            ctx.emit_bb_insts(*cond_bb, &empty_skip, out, emitted_blocks)?;
            match ctx.ssa.blocks[*cond_bb].term {
                // SCCP pruned the false branch -> emit ONLY `then`!
                Terminator::Jump(t) if t == *then_entry => {
                    emit_region(then_region, ctx, out, emitted_blocks, ret_val, tmp_counter)?;
                    ctx.emit_phi_copies(*then_exit, *merge_bb, out, tmp_counter)?;
                    Some(())
                }
                // SCCP pruned the true branch -> emit ONLY `else`!
                Terminator::Jump(t) if t == *else_entry => {
                    emit_region(else_region, ctx, out, emitted_blocks, ret_val, tmp_counter)?;
                    ctx.emit_phi_copies(*else_exit, *merge_bb, out, tmp_counter)?;
                    Some(())
                }
                Terminator::Branch { cond, .. } => {
                    let cexpr = ctx.val_expr(cond)?;
                    let mut t_stmts = Vec::new();
                    let mut t_ret = None;
                    emit_region(
                        then_region,
                        ctx,
                        &mut t_stmts,
                        emitted_blocks,
                        &mut t_ret,
                        tmp_counter,
                    )?;
                    ctx.emit_phi_copies(*then_exit, *merge_bb, &mut t_stmts, tmp_counter)?;

                    let mut e_stmts = Vec::new();
                    let mut e_ret = None;
                    emit_region(
                        else_region,
                        ctx,
                        &mut e_stmts,
                        emitted_blocks,
                        &mut e_ret,
                        tmp_counter,
                    )?;
                    ctx.emit_phi_copies(*else_exit, *merge_bb, &mut e_stmts, tmp_counter)?;

                    out.push(Stmt::If {
                        cond: cexpr,
                        then_blk: Block {
                            stmts: t_stmts,
                            tail: None,
                            span: ctx.fn_span,
                        },
                        else_blk: if e_stmts.is_empty() {
                            None
                        } else {
                            Some(Block {
                                stmts: e_stmts,
                                tail: None,
                                span: ctx.fn_span,
                            })
                        },
                        span: ctx.fn_span,
                    });
                    Some(())
                }
                _ => None,
            }
        }
        Region::While {
            preheader_bb,
            header_bb,
            body_region,
            latch_bb,
        } => {
            ctx.emit_bb_insts(*preheader_bb, &empty_skip, out, emitted_blocks)?;
            ctx.emit_phi_copies(*preheader_bb, *header_bb, out, tmp_counter)?;

            // Emit header condition evaluation before loop & at end of loop body
            let Terminator::Branch { cond, .. } = ctx.ssa.blocks[*header_bb].term else {
                return None;
            };
            let mut hdr_pre = Vec::new();
            let mut hdr_seen = BTreeSet::new();
            ctx.emit_bb_insts(*header_bb, &empty_skip, &mut hdr_pre, &mut hdr_seen)?;
            // If header has instructions beyond a simple condition, fall back safely
            if !hdr_pre.is_empty() {
                // Convert `while` with header instructions into `let mut __c = ...; while __c { body; __c = ...; }`
                let cond_var = format!("__ssa_wc_{}", *header_bb);
                out.extend(hdr_pre.clone());
                let cexpr = ctx.val_expr(cond)?;
                out.push(Stmt::Let {
                    mutable: true,
                    name: cond_var.clone(),
                    ty: Some(TypeExpr::Bool),
                    value: cexpr.clone(),
                    span: ctx.fn_span,
                });
                let mut b_stmts = Vec::new();
                let mut b_ret = None;
                emit_region(
                    body_region,
                    ctx,
                    &mut b_stmts,
                    emitted_blocks,
                    &mut b_ret,
                    tmp_counter,
                )?;
                ctx.emit_phi_copies(*latch_bb, *header_bb, &mut b_stmts, tmp_counter)?;
                b_stmts.extend(hdr_pre);
                b_stmts.push(Stmt::Assign {
                    target: LValue::Var(cond_var.clone(), ctx.fn_span),
                    op: AssignOp::Assign,
                    value: cexpr,
                    span: ctx.fn_span,
                });
                out.push(Stmt::While {
                    cond: Expr::Var(cond_var, ctx.fn_span),
                    invariants: Vec::new(),
                    decreases: None,
                    body: Block {
                        stmts: b_stmts,
                        tail: None,
                        span: ctx.fn_span,
                    },
                    span: ctx.fn_span,
                });
            } else {
                let cexpr = ctx.val_expr(cond)?;
                let mut b_stmts = Vec::new();
                let mut b_ret = None;
                emit_region(
                    body_region,
                    ctx,
                    &mut b_stmts,
                    emitted_blocks,
                    &mut b_ret,
                    tmp_counter,
                )?;
                ctx.emit_phi_copies(*latch_bb, *header_bb, &mut b_stmts, tmp_counter)?;
                out.push(Stmt::While {
                    cond: cexpr,
                    invariants: Vec::new(),
                    decreases: None,
                    body: Block {
                        stmts: b_stmts,
                        tail: None,
                        span: ctx.fn_span,
                    },
                    span: ctx.fn_span,
                });
            }
            Some(())
        }
        Region::ForRange {
            var,
            preheader_bb,
            start_val,
            end_val,
            header_bb,
            iv_phi_id,
            body_region,
            latch_bb,
        } => {
            // Emit ALL LICM-hoisted instructions in `preheader_bb` BEFORE the `for` loop!
            ctx.emit_bb_insts(*preheader_bb, &empty_skip, out, emitted_blocks)?;
            ctx.emit_phi_copies(*preheader_bb, *header_bb, out, tmp_counter)?;

            // Skip synthetic `iv + 1` increment in latch ONLY when no other instruction uses it
            // (GVN may legitimately share `iv + 1` with body expressions like `v.push(i + 1)`!).
            let mut latch_skip = BTreeSet::new();
            if let Some(iv_phi) = ctx.ssa.blocks[*header_bb]
                .phis
                .iter()
                .find(|p| p.id == *iv_phi_id)
            {
                if let Some(&(_, next_iv)) = iv_phi.incoming.iter().find(|(p, _)| *p == *latch_bb) {
                    let used_in_body = ctx.ssa.blocks.iter().any(|bb| {
                        bb.insts.iter().any(|i| i.op.operands().contains(&next_iv))
                            || matches!(bb.term, Terminator::Branch { cond, .. } if cond == next_iv)
                            || matches!(bb.term, Terminator::Return(Some(v)) if v == next_iv)
                    });
                    if !used_in_body {
                        latch_skip.insert(next_iv);
                    }
                }
            }

            let start_e = ctx.val_expr(*start_val)?;
            let end_e = ctx.val_expr(*end_val)?;
            let mut b_stmts = Vec::new();
            let mut b_ret = None;

            // Emit any remaining body instructions (skipping latch IV increment!)
            emit_region_with_skip(
                body_region,
                *latch_bb,
                &latch_skip,
                ctx,
                &mut b_stmts,
                emitted_blocks,
                &mut b_ret,
                tmp_counter,
            )?;
            ctx.emit_phi_copies(*latch_bb, *header_bb, &mut b_stmts, tmp_counter)?;

            out.push(Stmt::ForRange {
                var: var.clone(),
                start: start_e,
                end: end_e,
                body: Block {
                    stmts: b_stmts,
                    tail: None,
                    span: ctx.fn_span,
                },
                span: ctx.fn_span,
            });
            Some(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_region_with_skip(
    r: &Region,
    skip_bb: BlockId,
    skip_ids: &BTreeSet<ValueId>,
    ctx: &ReconstructCtx<'_>,
    out: &mut Vec<Stmt>,
    emitted_blocks: &mut BTreeSet<BlockId>,
    ret_val: &mut Option<Expr>,
    tmp_counter: &mut usize,
) -> Option<()> {
    match r {
        Region::Block(bid) if *bid == skip_bb => {
            ctx.emit_bb_insts(*bid, skip_ids, out, emitted_blocks)
        }
        Region::Seq(rs) => {
            for sub in rs {
                emit_region_with_skip(
                    sub,
                    skip_bb,
                    skip_ids,
                    ctx,
                    out,
                    emitted_blocks,
                    ret_val,
                    tmp_counter,
                )?;
            }
            Some(())
        }
        _ => emit_region(r, ctx, out, emitted_blocks, ret_val, tmp_counter),
    }
}

fn bind_for_iv_names(r: &Region, val_names: &mut HashMap<ValueId, String>) {
    match r {
        Region::Block(_) => {}
        Region::Seq(rs) => {
            for sub in rs {
                bind_for_iv_names(sub, val_names);
            }
        }
        Region::If {
            then_region,
            else_region,
            ..
        } => {
            bind_for_iv_names(then_region, val_names);
            bind_for_iv_names(else_region, val_names);
        }
        Region::While { body_region, .. } => bind_for_iv_names(body_region, val_names),
        Region::ForRange {
            var,
            iv_phi_id,
            body_region,
            ..
        } => {
            val_names.insert(*iv_phi_id, var.clone());
            bind_for_iv_names(body_region, val_names);
        }
    }
}

fn collect_for_iv_phis(r: &Region, out: &mut BTreeSet<ValueId>) {
    match r {
        Region::Block(_) => {}
        Region::Seq(rs) => {
            for sub in rs {
                collect_for_iv_phis(sub, out);
            }
        }
        Region::If {
            then_region,
            else_region,
            ..
        } => {
            collect_for_iv_phis(then_region, out);
            collect_for_iv_phis(else_region, out);
        }
        Region::While { body_region, .. } => collect_for_iv_phis(body_region, out),
        Region::ForRange {
            iv_phi_id,
            body_region,
            ..
        } => {
            out.insert(*iv_phi_id);
            collect_for_iv_phis(body_region, out);
        }
    }
}

// ============================================================================
// COST-DRIVEN CROSS-FUNCTION INLINING (FEEDS SSA SCCP / GVN / LICM / DCE!)
// ============================================================================

fn inline_small_pure_fns(m: &mut Module) -> usize {
    let mut candidates: BTreeMap<String, FnDef> = BTreeMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if is_inline_candidate(f) {
                candidates.insert(f.name.clone(), f.clone());
            }
        }
    }
    if candidates.is_empty() {
        return 0;
    }

    let mut total_inlined = 0usize;
    let mut counter = 0usize;
    for item in &mut m.items {
        if let Item::Fn(f) = item {
            if !f.type_params.is_empty() || f.tier == Tier::Gpu {
                continue;
            }
            let fname = f.name.clone();
            inline_calls_in_block(
                &mut f.body,
                &fname,
                &candidates,
                &mut counter,
                &mut total_inlined,
            );
        }
    }
    total_inlined
}

fn is_inline_candidate(f: &FnDef) -> bool {
    if f.name == "main"
        || f.name.starts_with("__ax_")
        || !f.type_params.is_empty()
        || f.tier != Tier::Shared
        || f.memo
        || !f.uses.is_empty()
        || !f.fails.is_empty()
        || f.body.stmts.len() > 8
        || f.body.tail.is_none()
    {
        return false;
    }
    if !matches!(
        f.ret_ty,
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
    ) {
        return false;
    }
    if f.params.iter().any(|p| {
        p.mode != ParamMode::Read
            || !matches!(
                p.ty,
                TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
            )
    }) {
        return false;
    }
    // Must be straight-line `let`s + pure tail expression (no loops, no early returns, no self/nested calls)
    for s in &f.body.stmts {
        match s {
            Stmt::Let {
                mutable: false,
                value,
                ..
            } if is_pure_leaf_expr(value) => {}
            _ => return false,
        }
    }
    f.body.tail.as_deref().is_some_and(is_pure_leaf_expr)
}

fn is_pure_leaf_expr(e: &Expr) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::Var(_, _) => true,
        Expr::Unary { expr, .. } => is_pure_leaf_expr(expr),
        Expr::Binary { lhs, rhs, .. } => is_pure_leaf_expr(lhs) && is_pure_leaf_expr(rhs),
        _ => false,
    }
}

fn subst_expr_vars(e: &Expr, map: &HashMap<String, Expr>) -> Expr {
    match e {
        Expr::Var(n, _) => map.get(n).cloned().unwrap_or_else(|| e.clone()),
        Expr::Unary { op, expr, span } => Expr::Unary {
            op: *op,
            expr: Box::new(subst_expr_vars(expr, map)),
            span: *span,
        },
        Expr::Binary { op, lhs, rhs, span } => Expr::Binary {
            op: *op,
            lhs: Box::new(subst_expr_vars(lhs, map)),
            rhs: Box::new(subst_expr_vars(rhs, map)),
            span: *span,
        },
        _ => e.clone(),
    }
}

fn inline_calls_in_block(
    blk: &mut Block,
    caller_name: &str,
    candidates: &BTreeMap<String, FnDef>,
    counter: &mut usize,
    total_inlined: &mut usize,
) {
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());
    for mut stmt in orig {
        let mut hoist = Vec::new();
        match &mut stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                inline_calls_in_expr(
                    value,
                    caller_name,
                    candidates,
                    &mut hoist,
                    counter,
                    total_inlined,
                );
            }
            Stmt::Return { value: Some(v), .. } => {
                inline_calls_in_expr(
                    v,
                    caller_name,
                    candidates,
                    &mut hoist,
                    counter,
                    total_inlined,
                );
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                inline_calls_in_expr(
                    cond,
                    caller_name,
                    candidates,
                    &mut hoist,
                    counter,
                    total_inlined,
                );
                inline_calls_in_block(then_blk, caller_name, candidates, counter, total_inlined);
                if let Some(eb) = else_blk {
                    inline_calls_in_block(eb, caller_name, candidates, counter, total_inlined);
                }
            }
            Stmt::While { cond, body, .. } => {
                inline_calls_in_block(body, caller_name, candidates, counter, total_inlined);
                let _ = cond;
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                inline_calls_in_expr(
                    start,
                    caller_name,
                    candidates,
                    &mut hoist,
                    counter,
                    total_inlined,
                );
                inline_calls_in_expr(
                    end,
                    caller_name,
                    candidates,
                    &mut hoist,
                    counter,
                    total_inlined,
                );
                inline_calls_in_block(body, caller_name, candidates, counter, total_inlined);
            }
            _ => {}
        }
        out.extend(hoist);
        out.push(stmt);
    }
    if let Some(t) = blk.tail.as_deref_mut() {
        let mut hoist = Vec::new();
        inline_calls_in_expr(
            t,
            caller_name,
            candidates,
            &mut hoist,
            counter,
            total_inlined,
        );
        out.extend(hoist);
    }
    blk.stmts = out;
}

fn inline_calls_in_expr(
    e: &mut Expr,
    caller_name: &str,
    candidates: &BTreeMap<String, FnDef>,
    hoist: &mut Vec<Stmt>,
    counter: &mut usize,
    total_inlined: &mut usize,
) {
    match e {
        Expr::Unary { expr, .. } => {
            inline_calls_in_expr(expr, caller_name, candidates, hoist, counter, total_inlined);
        }
        Expr::Binary { lhs, rhs, .. } => {
            inline_calls_in_expr(lhs, caller_name, candidates, hoist, counter, total_inlined);
            inline_calls_in_expr(rhs, caller_name, candidates, hoist, counter, total_inlined);
        }
        Expr::Call { callee, args, span } => {
            for a in args.iter_mut() {
                inline_calls_in_expr(
                    &mut a.expr,
                    caller_name,
                    candidates,
                    hoist,
                    counter,
                    total_inlined,
                );
            }
            if callee == caller_name {
                return;
            }
            let Some(cand) = candidates.get(callee) else {
                return;
            };
            if cand.params.len() != args.len() {
                return;
            }
            let sp = *span;
            *counter += 1;
            let tag = *counter;
            let mut subst: HashMap<String, Expr> = HashMap::new();
            for (p, a) in cand.params.iter().zip(args.iter()) {
                match &a.expr {
                    Expr::IntLit(_, _)
                    | Expr::FloatLit(_, _)
                    | Expr::BoolLit(_, _)
                    | Expr::Var(_, _) => {
                        subst.insert(p.name.clone(), a.expr.clone());
                    }
                    _ => {
                        let pname = format!("__inl_p{}_{}", tag, p.name);
                        hoist.push(Stmt::Let {
                            mutable: false,
                            name: pname.clone(),
                            ty: Some(p.ty.clone()),
                            value: a.expr.clone(),
                            span: sp,
                        });
                        subst.insert(p.name.clone(), Expr::Var(pname, sp));
                    }
                }
            }
            for s in &cand.body.stmts {
                if let Stmt::Let {
                    name, ty, value, ..
                } = s
                {
                    let lname = format!("__inl_l{}_{}", tag, name);
                    let new_val = subst_expr_vars(value, &subst);
                    hoist.push(Stmt::Let {
                        mutable: false,
                        name: lname.clone(),
                        ty: ty.clone(),
                        value: new_val,
                        span: sp,
                    });
                    subst.insert(name.clone(), Expr::Var(lname, sp));
                }
            }
            if let Some(tail) = &cand.body.tail {
                *e = subst_expr_vars(tail, &subst);
                *total_inlined += 1;
            }
        }
        Expr::MethodCall { args, .. } => {
            for a in args.iter_mut() {
                inline_calls_in_expr(
                    &mut a.expr,
                    caller_name,
                    candidates,
                    hoist,
                    counter,
                    total_inlined,
                );
            }
        }
        _ => {}
    }
}
