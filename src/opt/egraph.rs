//! E-Graph Equality Saturation Optimizer & SoA/Metal GPU Kernel Fusion Engine.
//!
//! Eliminates traditional compiler phase-ordering traps by representing exponentially
//! many algebraically equivalent expressions simultaneously in a congruence-closed e-graph,
//! extracting the globally minimum-cost form, and fusing consecutive SoA/GPU table passes
//! into single zero-copy Metal compute kernels (`map_gpu` fusion + `map_reduce_sum_gpu`).

use crate::ast::*;
use crate::opt::drop_pass::is_element_drop;
use crate::verify::builtins::can_change_element;
use crate::verify::check::parse_channel_elem_ty;
use crate::verify::effects::root_var;
use crate::verify::solver;
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod checked;
mod closed_form;
mod const_prop;
mod gpu_fusion;
mod matrix_pow;
mod u64_scope;
use closed_form::{bin, try_synthesize_closed_form_loop};
use const_prop::{count_self_calls_in_block, propagate_copies_and_constants};
use gpu_fusion::optimize_block;
use matrix_pow::{try_synthesize_fib_matrix_fast_pow, try_synthesize_linear_recurrence_fast_pow};
use u64_scope::{U64Scope, u64_fns};

#[derive(Debug, Clone, Default)]
pub struct OptStats {
    pub exprs_optimized: usize,
    pub cost_before: usize,
    pub cost_after: usize,
    pub gpu_kernels_fused: usize,
    pub map_reduce_fusions: usize,
    pub closed_form_loops_synthesized: usize,
    pub auto_memoized_fns: usize,
    pub matrix_fast_pow_synthesized: usize,
    pub auto_gpu_loops_offloaded: usize,
    pub translation_validations_proven: usize,
    pub copies_propagated: usize,
    pub dead_lets_eliminated: usize,
    pub ssa_fns_inlined: usize,
    pub ssa_functions_lowered: usize,
    pub ssa_phis_inserted: usize,
    pub ssa_constants_folded: usize,
    pub ssa_branches_pruned: usize,
    pub ssa_gvn_eliminated: usize,
    pub ssa_licm_hoisted: usize,
    pub ssa_bounds_elided: usize,
    pub ssa_dce_removed: usize,
}

impl OptStats {
    pub(crate) fn record_ssa_fn_stats(&mut self, ssa: &crate::opt::ssa::SsaFn) {
        self.ssa_functions_lowered += 1;
        self.ssa_phis_inserted += ssa.stats.phis_inserted;
        self.ssa_constants_folded += ssa.stats.constants_folded;
        self.ssa_branches_pruned += ssa.stats.branches_pruned;
        self.ssa_gvn_eliminated += ssa.stats.gvn_eliminated;
        self.ssa_licm_hoisted += ssa.stats.licm_hoisted;
        self.ssa_bounds_elided += ssa.stats.bounds_elided;
        self.ssa_dce_removed += ssa.stats.dce_removed;
        self.copies_propagated += ssa.stats.constants_folded + ssa.stats.gvn_eliminated;
        self.dead_lets_eliminated += ssa.stats.dce_removed;
    }

    pub(crate) fn merge_ssa_stats(&mut self, other: &OptStats) {
        self.ssa_functions_lowered += other.ssa_functions_lowered;
        self.ssa_phis_inserted += other.ssa_phis_inserted;
        self.ssa_constants_folded += other.ssa_constants_folded;
        self.ssa_branches_pruned += other.ssa_branches_pruned;
        self.ssa_gvn_eliminated += other.ssa_gvn_eliminated;
        self.ssa_licm_hoisted += other.ssa_licm_hoisted;
        self.ssa_bounds_elided += other.ssa_bounds_elided;
        self.ssa_dce_removed += other.ssa_dce_removed;
        self.copies_propagated += other.copies_propagated;
        self.dead_lets_eliminated += other.dead_lets_eliminated;
    }
}

type EId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ENode<'e> {
    Const(i128),
    Var(&'e str),
    Add(EId, EId),
    Sub(EId, EId),
    Mul(EId, EId),
    Div(EId, EId),
    Mod(EId, EId),
    Shl(EId, EId),
    Shr(EId, EId),
    BitAnd(EId, EId),
    BitOr(EId, EId),
    BitXor(EId, EId),
}

struct EGraph<'e> {
    parent: Vec<EId>,
    classes: BTreeMap<EId, Vec<ENode<'e>>>,
    memo: BTreeMap<ENode<'e>, EId>,
    worklist: Vec<EId>,
}

impl<'e> EGraph<'e> {
    fn new() -> Self {
        EGraph {
            parent: Vec::new(),
            classes: BTreeMap::new(),
            memo: BTreeMap::new(),
            worklist: Vec::new(),
        }
    }

    fn find(&mut self, mut id: EId) -> EId {
        while self.parent[id] != id {
            let grand = self.parent[self.parent[id]];
            self.parent[id] = grand;
            id = grand;
        }
        id
    }

    fn canonicalize(&mut self, node: &ENode<'e>) -> ENode<'e> {
        match node {
            ENode::Const(c) => ENode::Const(*c),
            ENode::Var(s) => ENode::Var(s),
            ENode::Add(a, b) => ENode::Add(self.find(*a), self.find(*b)),
            ENode::Sub(a, b) => ENode::Sub(self.find(*a), self.find(*b)),
            ENode::Mul(a, b) => ENode::Mul(self.find(*a), self.find(*b)),
            ENode::Div(a, b) => ENode::Div(self.find(*a), self.find(*b)),
            ENode::Mod(a, b) => ENode::Mod(self.find(*a), self.find(*b)),
            ENode::Shl(a, b) => ENode::Shl(self.find(*a), self.find(*b)),
            ENode::Shr(a, b) => ENode::Shr(self.find(*a), self.find(*b)),
            ENode::BitAnd(a, b) => ENode::BitAnd(self.find(*a), self.find(*b)),
            ENode::BitOr(a, b) => ENode::BitOr(self.find(*a), self.find(*b)),
            ENode::BitXor(a, b) => ENode::BitXor(self.find(*a), self.find(*b)),
        }
    }

    fn add(&mut self, node: ENode<'e>) -> EId {
        let canon = self.canonicalize(&node);
        if let Some(&id) = self.memo.get(&canon) {
            return self.find(id);
        }
        let id = self.parent.len();
        self.parent.push(id);
        self.classes.insert(id, vec![canon]);
        self.memo.insert(canon, id);
        id
    }

    fn union(&mut self, a: EId, b: EId) -> EId {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return ra;
        }
        self.parent[rb] = ra;
        if let Some(nodes_b) = self.classes.remove(&rb) {
            let entry = self.classes.entry(ra).or_default();
            for n in nodes_b {
                if !entry.contains(&n) {
                    entry.push(n);
                }
            }
        }
        self.worklist.push(ra);
        ra
    }

    fn rebuild(&mut self) {
        while !self.worklist.is_empty() {
            self.worklist.clear();
            for (node, id) in std::mem::take(&mut self.memo) {
                let cnode = self.canonicalize(&node);
                let cid = self.find(id);
                if let Some(&existing) = self.memo.get(&cnode) {
                    let existing_root = self.find(existing);
                    if existing_root != cid {
                        self.union(existing_root, cid);
                    }
                } else {
                    self.memo.insert(cnode, cid);
                }
            }
            let keys: Vec<EId> = self.classes.keys().copied().collect();
            for k in keys {
                if let Some(nodes) = self.classes.remove(&k) {
                    let root = self.find(k);
                    let mut dedup = self.classes.remove(&root).unwrap_or_default();
                    for n in nodes {
                        let cn = self.canonicalize(&n);
                        if !dedup.contains(&cn) {
                            dedup.push(cn);
                        }
                    }
                    self.classes.insert(root, dedup);
                }
            }
        }
    }

    fn const_val(&self, id: EId) -> Option<i128> {
        self.classes.get(&id)?.iter().find_map(|n| match n {
            ENode::Const(c) => Some(*c),
            _ => None,
        })
    }

    /// Checked multiplication traps when the shift would discard high bits.
    /// Avoid generating the unsafe candidate in the common unbounded case.
    fn fits_before_shift(&self, id: EId, shift: u32) -> bool {
        let bound = (u64::MAX >> shift) as i128;
        self.classes[&id].iter().any(|node| match *node {
            ENode::Const(n) => n <= bound,
            ENode::BitAnd(a, b) => [a, b]
                .iter()
                .any(|&x| self.const_val(x).is_some_and(|k| k <= bound)),
            ENode::Shr(_, n) => self.const_val(n).is_some_and(|v| v & 63 >= shift as i128),
            ENode::Mod(_, n) => self.const_val(n).is_some_and(|v| v > 0 && v - 1 <= bound),
            _ => false,
        })
    }

    /// Run bounded equality saturation until fixed point (or 8 iterations / 256 classes cap).
    fn saturate(&mut self) -> bool {
        for iter in 0..8 {
            if self.classes.len() > 256 {
                break;
            }
            let mut merges: Vec<(EId, ENode)> = Vec::new();
            let mut direct_unions: Vec<(EId, EId)> = Vec::new();

            let mut snapshot = Vec::with_capacity(self.memo.len());
            for (&cid, nodes) in &self.classes {
                snapshot.extend(nodes.iter().map(|&node| (cid, node)));
            }
            for (cid, node) in &snapshot {
                match *node {
                    ENode::Add(a, b) => {
                        // Constant folding
                        if let (Some(ca), Some(cb)) = (self.const_val(a), self.const_val(b))
                            && let Some(s) = ca.checked_add(cb).filter(|&v| v <= u64::MAX as i128)
                        {
                            merges.push((*cid, ENode::Const(s)));
                        }
                        // Identity: x + 0 == x
                        if self.const_val(b) == Some(0) {
                            direct_unions.push((*cid, a));
                        }
                        if self.const_val(a) == Some(0) {
                            direct_unions.push((*cid, b));
                        }
                        // Commutativity
                        merges.push((*cid, ENode::Add(b, a)));
                        // Associative constant folding: (x + c1) + c2 => x + (c1 + c2)
                        if let Some(c2) = self.const_val(b)
                            && let Some(anodes) = self.classes.get(&a).cloned()
                        {
                            for an in anodes {
                                if let ENode::Add(x, y) = an
                                    && let Some(c1) = self.const_val(y)
                                    && let Some(s) =
                                        c1.checked_add(c2).filter(|&v| v <= u64::MAX as i128)
                                {
                                    let cs = self.add(ENode::Const(s));
                                    merges.push((*cid, ENode::Add(x, cs)));
                                }
                            }
                        }
                        // Factoring: (k * x) + (k * y) => k * (x + y) (eliminates a multiply!)
                        if let (Some(anodes), Some(bnodes)) =
                            (self.classes.get(&a), self.classes.get(&b))
                        {
                            let a_muls: Vec<(EId, EId)> = anodes
                                .iter()
                                .filter_map(|n| match *n {
                                    ENode::Mul(x, y) => Some((x, y)),
                                    _ => None,
                                })
                                .collect();
                            let b_muls: Vec<(EId, EId)> = bnodes
                                .iter()
                                .filter_map(|n| match *n {
                                    ENode::Mul(x, y) => Some((x, y)),
                                    _ => None,
                                })
                                .collect();
                            for (ax, ay) in &a_muls {
                                for (bx, by) in &b_muls {
                                    // An arbitrary k may be zero, in which case a+b
                                    // could overflow even though both products are zero.
                                    if ax == bx && self.const_val(*ax).is_some_and(|k| k > 0) {
                                        let sum = self.add(ENode::Add(*ay, *by));
                                        merges.push((*cid, ENode::Mul(*ax, sum)));
                                    }
                                }
                            }
                        }
                    }
                    ENode::Sub(a, b) => {
                        if let (Some(ca), Some(cb)) = (self.const_val(a), self.const_val(b))
                            && let Some(d) = ca.checked_sub(cb)
                            && d >= 0
                        {
                            merges.push((*cid, ENode::Const(d)));
                        }
                        if self.const_val(b) == Some(0) {
                            direct_unions.push((*cid, a));
                        }
                        if a == b {
                            merges.push((*cid, ENode::Const(0)));
                        }
                    }
                    ENode::Mul(a, b) => {
                        if let (Some(ca), Some(cb)) = (self.const_val(a), self.const_val(b))
                            && let Some(p) = ca.checked_mul(cb).filter(|&v| v <= u64::MAX as i128)
                        {
                            merges.push((*cid, ENode::Const(p)));
                        }
                        if self.const_val(b) == Some(0) || self.const_val(a) == Some(0) {
                            merges.push((*cid, ENode::Const(0)));
                        }
                        if self.const_val(b) == Some(1) {
                            direct_unions.push((*cid, a));
                        }
                        if self.const_val(a) == Some(1) {
                            direct_unions.push((*cid, b));
                        }
                        merges.push((*cid, ENode::Mul(b, a)));
                        // Strength reduction: x * 2^k => x << k (6 cycles -> 1 cycle!)
                        if let Some(c) = self.const_val(b)
                            && c > 1
                            && (c & (c - 1)) == 0
                        {
                            let shift = c.trailing_zeros() as i128;
                            if shift <= 63 && self.fits_before_shift(a, shift as u32) {
                                let cs = self.add(ENode::Const(shift));
                                merges.push((*cid, ENode::Shl(a, cs)));
                            }
                        }
                        // Associative constant folding: (x * c1) * c2 => x * (c1 * c2)
                        if let Some(c2) = self.const_val(b)
                            && let Some(anodes) = self.classes.get(&a).cloned()
                        {
                            for an in anodes {
                                if let ENode::Mul(x, y) = an
                                    && let Some(c1) = self.const_val(y)
                                    && let Some(p) =
                                        c1.checked_mul(c2).filter(|&v| v <= u64::MAX as i128)
                                {
                                    let cp = self.add(ENode::Const(p));
                                    merges.push((*cid, ENode::Mul(x, cp)));
                                }
                            }
                        }
                    }
                    ENode::Div(a, b) => {
                        if let (Some(ca), Some(cb)) = (self.const_val(a), self.const_val(b))
                            && cb != 0
                        {
                            merges.push((*cid, ENode::Const(ca / cb)));
                        }
                        if self.const_val(b) == Some(1) {
                            direct_unions.push((*cid, a));
                        }
                        if self.const_val(a) == Some(0)
                            && self.const_val(b).map(|v| v != 0).unwrap_or(false)
                        {
                            merges.push((*cid, ENode::Const(0)));
                        }
                        // Strength reduction: x / 2^k => x >> k (24 cycles -> 1 cycle!)
                        if let Some(c) = self.const_val(b)
                            && c > 1
                            && (c & (c - 1)) == 0
                        {
                            let shift = c.trailing_zeros() as i128;
                            if shift <= 60 {
                                let cs = self.add(ENode::Const(shift));
                                merges.push((*cid, ENode::Shr(a, cs)));
                            }
                        }
                    }
                    ENode::Mod(a, b) => {
                        if let (Some(ca), Some(cb)) = (self.const_val(a), self.const_val(b))
                            && cb != 0
                        {
                            merges.push((*cid, ENode::Const(ca % cb)));
                        }
                        if self.const_val(b) == Some(1) {
                            merges.push((*cid, ENode::Const(0)));
                        }
                        // Strength reduction: x % 2^k => x & (2^k - 1) (24 cycles -> 1 cycle!)
                        if let Some(c) = self.const_val(b)
                            && c > 1
                            && (c & (c - 1)) == 0
                            && c <= (1i128 << 60)
                        {
                            let mask = self.add(ENode::Const(c - 1));
                            merges.push((*cid, ENode::BitAnd(a, mask)));
                        }
                    }
                    ENode::BitAnd(a, b) => {
                        if a == b {
                            direct_unions.push((*cid, a));
                        }
                        if self.const_val(b) == Some(0) || self.const_val(a) == Some(0) {
                            merges.push((*cid, ENode::Const(0)));
                        }
                    }
                    ENode::BitOr(a, b) => {
                        if a == b {
                            direct_unions.push((*cid, a));
                        }
                        if self.const_val(b) == Some(0) {
                            direct_unions.push((*cid, a));
                        }
                        if self.const_val(a) == Some(0) {
                            direct_unions.push((*cid, b));
                        }
                    }
                    ENode::BitXor(a, b) => {
                        if a == b {
                            merges.push((*cid, ENode::Const(0)));
                        }
                        if self.const_val(b) == Some(0) {
                            direct_unions.push((*cid, a));
                        }
                        if self.const_val(a) == Some(0) {
                            direct_unions.push((*cid, b));
                        }
                    }
                    ENode::Shl(a, b) | ENode::Shr(a, b) if self.const_val(b) == Some(0) => {
                        direct_unions.push((*cid, a));
                    }
                    _ => {}
                }
            }

            // Without any rewrite, the input already has the only possible cost.
            if merges.is_empty() && direct_unions.is_empty() {
                return iter != 0;
            }
            let prev_classes = self.classes.len();
            let prev_memo = self.memo.len();
            for (cid, enode) in merges {
                let nid = self.add(enode);
                self.union(cid, nid);
            }
            for (a, b) in direct_unions {
                self.union(a, b);
            }
            self.rebuild();
            if self.classes.len() == prev_classes && self.memo.len() == prev_memo {
                break;
            }
        }
        true
    }

    /// Cost-guided global extraction (hardware latency weights: Const/Var=1, Add/Sub=2, Mul=6, Div/Mod=24)
    fn extract_cheaper(&mut self, root: EId, span: Span, before: usize) -> Option<(Expr, usize)> {
        let mut best: BTreeMap<EId, (usize, ENode)> = BTreeMap::new();
        for _ in 0..16 {
            let mut changed = false;
            for (&cid, nodes) in &self.classes {
                for node in nodes {
                    if let Some(c) = node_cost(node, &best) {
                        let better = best.get(&cid).map(|(old, _)| c < *old).unwrap_or(true);
                        if better {
                            best.insert(cid, (c, *node));
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let r = self.find(root);
        let cost = best.get(&r)?.0;
        (cost < before).then(|| (rebuild_expr(r, &best, span, 0), cost))
    }
}

fn node_cost(node: &ENode, best: &BTreeMap<EId, (usize, ENode)>) -> Option<usize> {
    match node {
        ENode::Const(_) | ENode::Var(_) => Some(1),
        ENode::Shl(a, b)
        | ENode::Shr(a, b)
        | ENode::BitAnd(a, b)
        | ENode::BitOr(a, b)
        | ENode::BitXor(a, b) => Some(1 + best.get(a)?.0 + best.get(b)?.0),
        ENode::Add(a, b) | ENode::Sub(a, b) => Some(2 + best.get(a)?.0 + best.get(b)?.0),
        ENode::Mul(a, b) => Some(6 + best.get(a)?.0 + best.get(b)?.0),
        ENode::Div(a, b) | ENode::Mod(a, b) => Some(24 + best.get(a)?.0 + best.get(b)?.0),
    }
}

fn rebuild_expr(id: EId, best: &BTreeMap<EId, (usize, ENode)>, span: Span, depth: usize) -> Expr {
    if depth > 32 {
        return Expr::IntLit(0, span);
    }
    match best.get(&id).map(|(_, n)| n) {
        Some(ENode::Const(c)) => Expr::IntLit(*c, span),
        Some(ENode::Var(s)) => Expr::Var((*s).to_owned(), span),
        Some(ENode::Add(a, b)) => Expr::Binary {
            op: BinOp::Add,
            lhs: Box::new(rebuild_expr(*a, best, span, depth + 1)),
            rhs: Box::new(rebuild_expr(*b, best, span, depth + 1)),
            span,
        },
        Some(ENode::Sub(a, b)) => Expr::Binary {
            op: BinOp::Sub,
            lhs: Box::new(rebuild_expr(*a, best, span, depth + 1)),
            rhs: Box::new(rebuild_expr(*b, best, span, depth + 1)),
            span,
        },
        Some(ENode::Mul(a, b)) => Expr::Binary {
            op: BinOp::Mul,
            lhs: Box::new(rebuild_expr(*a, best, span, depth + 1)),
            rhs: Box::new(rebuild_expr(*b, best, span, depth + 1)),
            span,
        },
        Some(ENode::Div(a, b)) => Expr::Binary {
            op: BinOp::Div,
            lhs: Box::new(rebuild_expr(*a, best, span, depth + 1)),
            rhs: Box::new(rebuild_expr(*b, best, span, depth + 1)),
            span,
        },
        Some(ENode::Mod(a, b)) => Expr::Binary {
            op: BinOp::Mod,
            lhs: Box::new(rebuild_expr(*a, best, span, depth + 1)),
            rhs: Box::new(rebuild_expr(*b, best, span, depth + 1)),
            span,
        },
        Some(ENode::Shl(a, b)) => Expr::Binary {
            op: BinOp::Shl,
            lhs: Box::new(rebuild_expr(*a, best, span, depth + 1)),
            rhs: Box::new(rebuild_expr(*b, best, span, depth + 1)),
            span,
        },
        Some(ENode::Shr(a, b)) => Expr::Binary {
            op: BinOp::Shr,
            lhs: Box::new(rebuild_expr(*a, best, span, depth + 1)),
            rhs: Box::new(rebuild_expr(*b, best, span, depth + 1)),
            span,
        },
        Some(ENode::BitAnd(a, b)) => Expr::Binary {
            op: BinOp::BitAnd,
            lhs: Box::new(rebuild_expr(*a, best, span, depth + 1)),
            rhs: Box::new(rebuild_expr(*b, best, span, depth + 1)),
            span,
        },
        Some(ENode::BitOr(a, b)) => Expr::Binary {
            op: BinOp::BitOr,
            lhs: Box::new(rebuild_expr(*a, best, span, depth + 1)),
            rhs: Box::new(rebuild_expr(*b, best, span, depth + 1)),
            span,
        },
        Some(ENode::BitXor(a, b)) => Expr::Binary {
            op: BinOp::BitXor,
            lhs: Box::new(rebuild_expr(*a, best, span, depth + 1)),
            rhs: Box::new(rebuild_expr(*b, best, span, depth + 1)),
            span,
        },
        None => Expr::IntLit(0, span),
    }
}

// Reject unsupported subtrees and oversized inputs before interning any nodes.
fn input_cost(e: &Expr, remaining: &mut usize) -> Option<usize> {
    *remaining = remaining.checked_sub(1)?;
    match e {
        Expr::IntLit(v, _) if u64::try_from(*v).is_ok() => Some(1),
        Expr::Var(_, _) => Some(1),
        Expr::Binary { op, lhs, rhs, .. } => {
            let op_c = match op {
                BinOp::Shl | BinOp::Shr | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => 1,
                BinOp::Add | BinOp::Sub => 2,
                BinOp::Mul => 6,
                BinOp::Div | BinOp::Mod => 24,
                _ => return None,
            };
            Some(op_c + input_cost(lhs, remaining)? + input_cost(rhs, remaining)?)
        }
        _ => None,
    }
}

fn lower_to_egraph<'e>(e: &'e Expr, eg: &mut EGraph<'e>) -> Option<EId> {
    match e {
        Expr::IntLit(v, _) if u64::try_from(*v).is_ok() => Some(eg.add(ENode::Const(*v))),
        Expr::Var(s, _) => Some(eg.add(ENode::Var(s))),
        Expr::Binary { op, lhs, rhs, .. } => {
            let a = lower_to_egraph(lhs, eg)?;
            let b = lower_to_egraph(rhs, eg)?;
            let node = match op {
                BinOp::Add => ENode::Add(a, b),
                BinOp::Sub => ENode::Sub(a, b),
                BinOp::Mul => ENode::Mul(a, b),
                BinOp::Div => ENode::Div(a, b),
                BinOp::Mod => ENode::Mod(a, b),
                BinOp::Shl => ENode::Shl(a, b),
                BinOp::Shr => ENode::Shr(a, b),
                BinOp::BitAnd => ENode::BitAnd(a, b),
                BinOp::BitOr => ENode::BitOr(a, b),
                BinOp::BitXor => ENode::BitXor(a, b),
                _ => return None,
            };
            Some(eg.add(node))
        }
        _ => None,
    }
}

/// Optimize a pure arithmetic expression over `u64` variables using E-Graph equality saturation,
/// validating both the result bits and first arithmetic fault with Z3.
pub fn optimize_expr_egraph(expr: &Expr) -> Option<(Expr, usize, usize)> {
    optimize_int_expr(expr, || true)
}

fn optimize_int_expr(expr: &Expr, unsigned: impl FnOnce() -> bool) -> Option<(Expr, usize, usize)> {
    // Only run on compound arithmetic expressions within combinatorial saturation budget
    let Expr::Binary { op, lhs, rhs, .. } = expr else {
        return None;
    };
    // Fast-path: trivial leaf `var op nonzero_const` or distinct `var op var` for Add/Sub/Bit*
    // has no cheaper algebraic form in the e-graph (saves full EGraph allocation on `i + 1`, etc.).
    let is_trivial_irreducible = match (op, lhs.as_ref(), rhs.as_ref()) {
        (BinOp::Add | BinOp::Sub, Expr::Var(_, _), Expr::IntLit(c, _))
        | (BinOp::Add, Expr::IntLit(c, _), Expr::Var(_, _))
            if *c != 0 =>
        {
            true
        }
        (
            BinOp::Add | BinOp::Sub | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor,
            Expr::Var(a, _),
            Expr::Var(b, _),
        ) if a != b => true,
        _ => false,
    };
    if is_trivial_irreducible {
        return None;
    }
    let before = input_cost(expr, &mut 24)?;
    // Only ask for type information on bounded candidates. Applying u64 laws
    // to mixed or signed operands would be unsound.
    if !unsigned() {
        return None;
    }
    let mut eg = EGraph::new();
    let root = lower_to_egraph(expr, &mut eg)?;
    if !eg.saturate() {
        return None;
    }
    let (best_expr, after) = eg.extract_cheaper(root, expr.span(), before)?;
    checked::equivalent(expr, &best_expr).then_some((best_expr, before, after))
}

/// Z3 Translation Validation for GPU kernel fusion:
/// proves ∀x: (x * m1 + a1) * m2 + a2 == x * new_m + new_a
pub fn verify_gpu_fusion_z3(
    m1: i128,
    a1: i128,
    m2: i128,
    a2: i128,
    new_m: i128,
    new_a: i128,
) -> bool {
    let script = format!(
        "(declare-const x Int)\n\
         (assert (not (= (+ (* (+ (* x {}) {}) {}) {}) (+ (* x {}) {}))))\n\
         (check-sat)\n",
        smt_int(m1),
        smt_int(a1),
        smt_int(m2),
        smt_int(a2),
        smt_int(new_m),
        smt_int(new_a)
    );
    run_z3_unsat(&script)
}

fn smt_int(v: i128) -> String {
    if v < 0 {
        format!("(- {})", v.unsigned_abs())
    } else {
        v.to_string()
    }
}

fn smt_real(v: i128) -> String {
    if v < 0 {
        format!("(- {}.0)", v.unsigned_abs())
    } else {
        format!("{}.0", v)
    }
}

fn run_z3_unsat(script: &str) -> bool {
    solver::query(script, None).is_ok_and(|answer| answer.status == "unsat")
}

/// Optimize an entire Axiom module:
///   1. E-Graph equality saturation on arithmetic expressions
///   2. Auto-offload plain table `for i in 0..T.len()` loops -> Metal 3 GPU (`map_gpu` / `sum`)
///   3. SoA / Metal GPU kernel fusion (`add_all` + `map_gpu` + `sum` -> single-pass `map_reduce_sum_gpu`)
///   4. Z3-Proven O(n) & O(n^2) -> O(1) Closed-Form Loop Synthesis (linear, quadratic, nested triangular/rectangular)
///   5. Automatic pure exponential-recursion memoization (`uses {}` + >=2 self-calls -> hardware L1 `@memo`)
pub fn optimize_module(m: &mut Module) -> OptStats {
    optimize_module_inner(
        m,
        Target {
            ast_roundtrip: true,
            auto_memo: true,
            gpu_kernels: true,
        },
    )
}

/// Optimize a module prior to SSA-direct codegen with LLVM.
/// Runs AST-level Phase 1 (matrix fast-pow, auto-`@memo`), cross-function pure inlining,
/// and Phase 3 (E-Graph saturation, closed-form O(1) loops, GPU fusion), while skipping
/// the redundant `AST -> SSA -> run_pipeline -> reconstruct_ast_from_ssa` round-trip
/// because every codegen backend immediately lowers and optimizes `SsaFn` directly.
pub fn optimize_module_for_codegen(m: &mut Module) -> OptStats {
    optimize_module_inner(
        m,
        Target {
            ast_roundtrip: false,
            auto_memo: true,
            gpu_kernels: true,
        },
    )
}

/// `optimize_module_for_codegen` for the ARM64 and x86_64 emitters, which have no GPU kernels.
pub fn optimize_module_for_direct(m: &mut Module) -> OptStats {
    optimize_module_inner(
        m,
        Target {
            ast_roundtrip: false,
            auto_memo: true,
            gpu_kernels: false,
        },
    )
}

/// `optimize_module_for_direct` for an object file, which cannot hold a memo table. Only a function
/// with `@memo` in the source has `memo` set after it.
pub fn optimize_module_for_object(m: &mut Module) -> OptStats {
    optimize_module_inner(
        m,
        Target {
            ast_roundtrip: false,
            auto_memo: false,
            gpu_kernels: false,
        },
    )
}

struct Target {
    ast_roundtrip: bool,
    auto_memo: bool,
    gpu_kernels: bool,
}

pub(crate) fn auto_memo_candidate(f: &FnDef) -> bool {
    !f.memo
        && f.type_params.is_empty()
        && f.uses.is_empty()
        && f.fails.is_empty()
        && f.params.len() == 1
        && f.params[0].mode == ParamMode::Read
        && matches!(f.params[0].ty, TypeExpr::U64 | TypeExpr::I64)
        && matches!(f.ret_ty, TypeExpr::U64 | TypeExpr::I64)
        && count_self_calls_in_block(&f.body, &f.name) >= 2
}

fn optimize_module_inner(m: &mut Module, target: Target) -> OptStats {
    let mut stats = OptStats::default();
    let table_names: BTreeSet<String> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Table(t) => Some(t.name.clone()),
            _ => None,
        })
        .collect();
    let gpu_tables = target.gpu_kernels.then_some(&table_names);

    // Phase 1: Z3-verified O(log n) Matrix Fast-Pow synthesis & auto-@memo on pure tree recursion
    for item in &mut m.items {
        if let Item::Fn(f) = item {
            if try_synthesize_fib_matrix_fast_pow(f) || try_synthesize_linear_recurrence_fast_pow(f)
            {
                stats.matrix_fast_pow_synthesized += 1;
                stats.translation_validations_proven += 1;
            } else if target.auto_memo && auto_memo_candidate(f) {
                f.memo = true;
                stats.auto_memoized_fns += 1;
            }
        }
    }

    // Phase 1b: Interprocedural Pure-Call Loop-Invariant Code Motion (Effect+MVS driven!)
    // Hoists provably pure read-only scalar function calls with loop-invariant arguments out of
    // `for` loops BEFORE inlining so LLVM, ARM64 JIT, x86_64, and WASM all eliminate redundant
    // full-pass recomputations soundly!
    stats.ssa_licm_hoisted += hoist_pure_loop_invariant_calls(m);

    // Phase 2: Cross-function pure inlining (+ optional SSA->AST round-trip for AST consumers)
    if target.ast_roundtrip {
        let ssa_stats = crate::opt::ssa::optimize_module_ssa(m);
        stats.ssa_fns_inlined = ssa_stats.fns_inlined;
        stats.ssa_functions_lowered = ssa_stats.functions_lowered;
        stats.ssa_phis_inserted = ssa_stats.phis_inserted;
        stats.ssa_constants_folded = ssa_stats.constants_folded;
        stats.ssa_branches_pruned = ssa_stats.branches_pruned;
        stats.ssa_gvn_eliminated = ssa_stats.gvn_eliminated;
        stats.ssa_licm_hoisted += ssa_stats.licm_hoisted;
        stats.ssa_bounds_elided = ssa_stats.bounds_elided;
        stats.ssa_dce_removed = ssa_stats.dce_removed;
        stats.copies_propagated += ssa_stats.constants_folded + ssa_stats.gvn_eliminated;
        stats.dead_lets_eliminated += ssa_stats.dce_removed;
    } else {
        stats.ssa_fns_inlined = crate::opt::ssa::inline_small_pure_fns_for_codegen(m);
    }

    // Phase 3: E-Graph Equality Saturation, O(1) Closed-Form Loops, Copy/Const Prop & GPU Fusion
    let u64_fns = u64_fns(m);
    for item in &mut m.items {
        if let Item::Fn(f) = item {
            propagate_copies_and_constants(f, &table_names, &mut stats);
            let mut scope = U64Scope::new(f, &u64_fns);
            optimize_block(&mut f.body, gpu_tables, &mut scope, &mut stats);
        }
    }
    stats
}

fn is_readonly_method(method: &str) -> bool {
    matches!(
        method,
        "len"
            | "get"
            | "get_unchecked"
            | "sum"
            | "wrapping_sum"
            | "has"
            | "byte_size"
            | "find_byte"
            | "count_byte"
            | "parse_u64_at"
            | "contains"
            | "starts_with"
            | "ends_with"
            | "byte_at"
            | "byte_at_or"
            | "eq_slice"
            | "slice_eq"
            | "slices_eq"
    )
}

fn expr_is_readonly_pure<'a>(e: &'a Expr, is_pure: &mut impl FnMut(&'a str) -> bool) -> bool {
    match e {
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StrLit(_, _)
        | Expr::Var(_, _) => true,
        Expr::Binary { lhs, rhs, .. } => {
            expr_is_readonly_pure(lhs, is_pure) && expr_is_readonly_pure(rhs, is_pure)
        }
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => {
            expr_is_readonly_pure(expr, is_pure)
        }
        Expr::Call { callee, args, .. } => {
            is_pure(callee)
                && args
                    .iter()
                    .all(|a| a.mode == ParamMode::Read && expr_is_readonly_pure(&a.expr, is_pure))
        }
        Expr::MethodCall { method, args, .. } => {
            is_readonly_method(method)
                && args
                    .iter()
                    .all(|a| a.mode == ParamMode::Read && expr_is_readonly_pure(&a.expr, is_pure))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            expr_is_readonly_pure(cond, is_pure)
                && block_is_readonly_pure(then_blk, is_pure)
                && block_is_readonly_pure(else_blk, is_pure)
        }
        _ => false,
    }
}

fn block_is_readonly_pure<'a>(blk: &'a Block, is_pure: &mut impl FnMut(&'a str) -> bool) -> bool {
    for s in &blk.stmts {
        let ok = match s {
            Stmt::Let { value, .. } => expr_is_readonly_pure(value, is_pure),
            Stmt::Assign { target, value, .. } => {
                matches!(target, LValue::Var(_, _) | LValue::Field { .. })
                    && expr_is_readonly_pure(value, is_pure)
            }
            Stmt::ExprStmt { expr, .. } => expr_is_readonly_pure(expr, is_pure),
            Stmt::Return { value, .. } => value
                .as_ref()
                .is_none_or(|v| expr_is_readonly_pure(v, is_pure)),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                expr_is_readonly_pure(cond, is_pure)
                    && block_is_readonly_pure(then_blk, is_pure)
                    && else_blk
                        .as_ref()
                        .is_none_or(|eb| block_is_readonly_pure(eb, is_pure))
            }
            Stmt::While { cond, body, .. } => {
                expr_is_readonly_pure(cond, is_pure) && block_is_readonly_pure(body, is_pure)
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                expr_is_readonly_pure(start, is_pure)
                    && expr_is_readonly_pure(end, is_pure)
                    && block_is_readonly_pure(body, is_pure)
            }
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    blk.tail
        .as_ref()
        .is_none_or(|t| expr_is_readonly_pure(t, is_pure))
}

struct PureFn {
    ret_ty: TypeExpr,
    /// Which parameters can be, or have in them, a container, which can have more than one name.
    reads_container: Vec<bool>,
}

fn collect_pure_scalar_fns(m: &Module) -> BTreeMap<String, PureFn> {
    let reads_container = |p: &Param| {
        !matches!(
            p.ty,
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Str
        )
    };
    let mut pure = BTreeMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item
            && f.type_params.is_empty()
            && f.uses.is_empty()
            && f.fails.is_empty()
            && f.tier != Tier::Gpu
            && matches!(
                f.ret_ty,
                TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
            )
            && f.params.iter().all(|p| {
                // A channel changes without `mut`: every holder may send and receive.
                let is_channel =
                    matches!(&p.ty, TypeExpr::Named(n) if parse_channel_elem_ty(n).is_some());
                p.mode == ParamMode::Read && !is_channel
            })
        {
            let pure_fn = PureFn {
                ret_ty: f.ret_ty.clone(),
                reads_container: f.params.iter().map(reads_container).collect(),
            };
            pure.insert(f.name.clone(), pure_fn);
        }
    }
    // Propagate exclusions backwards. A cycle stays pure unless it
    // contains or calls an impure function. Visit each body only once.
    let mut callers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut impure = Vec::new();
    for item in &m.items {
        let Item::Fn(f) = item else { continue };
        if pure.contains_key(&f.name)
            && !block_is_readonly_pure(&f.body, &mut |callee| {
                callers.entry(callee).or_default().push(&f.name);
                pure.contains_key(callee)
            })
        {
            impure.push(f.name.as_str());
        }
    }
    while let Some(name) = impure.pop() {
        if pure.remove(name).is_some() {
            impure.extend(callers.get(name).into_iter().flatten().copied());
        }
    }
    pure
}

/// What `collect_stmt_mutated_vars` finds.
pub(crate) trait MutatedVars {
    /// `name` stands for a new variable, or gets another value.
    fn rebound(&mut self, name: &str);

    /// The value in `name` can change in place.
    fn changed_in_place(&mut self, name: &str);

    /// The container in `name` gets another value for one of its elements.
    fn element_set(&mut self, name: &str) {
        self.changed_in_place(name);
    }

    /// The vector in `name` gets one more element at its end.
    fn pushed(&mut self, name: &str) {
        self.changed_in_place(name);
    }

    fn bound(&mut self, name: &str, _ty: Option<&TypeExpr>, _value: &Expr) {
        self.rebound(name);
    }

    fn method_called(&mut self, receiver: &str, method: &str) {
        let is_module = crate::verify::builtins::is_text_module(receiver)
            || matches!(receiver, "Vec" | "Map" | "StrMap" | "StrBuf");
        if matches!(method, "set" | "set_unchecked") {
            self.element_set(receiver);
        } else if method == "push" {
            self.pushed(receiver);
        } else if !is_module && !is_readonly_method(method) && !self.is_channel(receiver) {
            self.changed_in_place(receiver);
        }
    }

    /// Whether a method call leaves `name` as it is, because every holder of a channel may send and
    /// receive at any time.
    fn is_channel(&self, _name: &str) -> bool {
        false
    }

    /// The arguments follow, as uses.
    fn called(&mut self, _callee: &str, _args: &[CallArg]) {}

    fn used(&mut self, _name: &str) {}

    /// What the body does follows.
    fn closure(&mut self, _params: &[String], _body: &Expr) {}
}

impl MutatedVars for BTreeSet<String> {
    fn rebound(&mut self, name: &str) {
        self.insert(name.to_string());
    }

    fn changed_in_place(&mut self, name: &str) {
        self.insert(name.to_string());
    }
}

pub(crate) fn collect_loop_mutated_vars(blk: &Block, mutated: &mut impl MutatedVars) {
    for s in &blk.stmts {
        collect_stmt_mutated_vars(s, mutated);
    }
    if let Some(t) = &blk.tail {
        collect_expr_mutated_vars(t, mutated);
    }
}

pub(crate) fn collect_stmt_mutated_vars(s: &Stmt, mutated: &mut impl MutatedVars) {
    match s {
        Stmt::Let {
            name, ty, value, ..
        } => {
            mutated.bound(name, ty.as_ref(), value);
            collect_expr_mutated_vars(value, mutated);
        }
        Stmt::Assign { target, value, .. } => {
            match target {
                LValue::Var(v, _) => mutated.rebound(v),
                LValue::Field { base, .. } => mutated.changed_in_place(base),
                LValue::Index { base, index, .. } => {
                    mutated.element_set(base);
                    collect_expr_mutated_vars(index, mutated);
                }
                LValue::TableField { key, .. } => collect_expr_mutated_vars(key, mutated),
            }
            collect_expr_mutated_vars(value, mutated);
        }
        Stmt::ExprStmt { expr, .. } => collect_expr_mutated_vars(expr, mutated),
        Stmt::Return { value: Some(v), .. }
        | Stmt::Fail {
            message: Some(v), ..
        } => collect_expr_mutated_vars(v, mutated),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_expr_mutated_vars(cond, mutated);
            collect_loop_mutated_vars(then_blk, mutated);
            if let Some(eb) = else_blk {
                collect_loop_mutated_vars(eb, mutated);
            }
        }
        Stmt::While { cond, body, .. } => {
            collect_expr_mutated_vars(cond, mutated);
            collect_loop_mutated_vars(body, mutated);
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
            mutated.rebound(var);
            if let Stmt::ParFor {
                reduce: Some((total, _)),
                ..
            } = s
            {
                mutated.rebound(total);
            }
            collect_expr_mutated_vars(start, mutated);
            collect_expr_mutated_vars(end, mutated);
            collect_loop_mutated_vars(body, mutated);
        }
        Stmt::ForIn {
            var, iter, body, ..
        } => {
            mutated.rebound(var);
            collect_expr_mutated_vars(iter, mutated);
            collect_loop_mutated_vars(body, mutated);
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            collect_loop_mutated_vars(body, mutated);
        }
        _ => {}
    }
}

/// Calls `found` with each variable that the place `e` is in: the one at the start of a path through
/// fields, elements and methods that can give an element. A change of the place changes them all.
fn each_holder(e: &Expr, found: &mut dyn FnMut(&str)) {
    let mut of_tail = |block: &Block| {
        if let Some(tail) = &block.tail {
            each_holder(tail, found);
        }
    };
    match e {
        Expr::Var(name, _)
        | Expr::TableIndex { table: name, .. }
        | Expr::MethodCall { receiver: name, .. } => found(name),
        Expr::FieldAccess { expr, .. }
        | Expr::MethodCallExpr { receiver: expr, .. }
        | Expr::Old(expr, _)
        | Expr::Try { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Handle { body: expr, .. } => each_holder(expr, found),
        Expr::Call { args, .. } => args.iter().for_each(|a| each_holder(&a.expr, found)),
        Expr::TierRpc { body, .. } => of_tail(body),
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => {
            of_tail(then_blk);
            of_tail(else_blk);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            each_holder(scrutinee, found);
            arms.iter().for_each(|arm| each_holder(&arm.body, found));
        }
        // They make a new value.
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Hole { .. }
        | Expr::Unary { .. }
        | Expr::Binary { .. }
        | Expr::StructLit { .. }
        | Expr::VariantLit { .. }
        | Expr::Closure { .. }
        | Expr::FormatStr { .. }
        | Expr::VecLit { .. } => {}
    }
}

fn collect_args_mutated_vars(args: &[CallArg], mutated: &mut impl MutatedVars) {
    for a in args {
        if a.mode != ParamMode::Read {
            each_holder(&a.expr, &mut |name| mutated.changed_in_place(name));
        }
        collect_expr_mutated_vars(&a.expr, mutated);
    }
}

fn collect_pattern_mutated_vars(pattern: &Pattern, mutated: &mut impl MutatedVars) {
    match pattern {
        Pattern::Bind(name) => mutated.rebound(name),
        Pattern::Variant { bind, .. } => bind.iter().for_each(|name| mutated.rebound(name)),
        Pattern::Tuple(parts) | Pattern::Or(parts) => {
            for part in parts {
                collect_pattern_mutated_vars(part, mutated);
            }
        }
        Pattern::Wildcard
        | Pattern::Int(_)
        | Pattern::Range { .. }
        | Pattern::Bool(_)
        | Pattern::Str(_) => {}
    }
}

pub(crate) fn collect_expr_mutated_vars(e: &Expr, mutated: &mut impl MutatedVars) {
    match e {
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Hole { .. } => {}
        Expr::Var(name, _) => mutated.used(name),
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            mutated.method_called(receiver, method);
            collect_args_mutated_vars(args, mutated);
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } => {
            let changes = match root_var(receiver) {
                Some(_) => !is_readonly_method(method),
                None => can_change_element(method),
            };
            if changes {
                each_holder(receiver, &mut |name| mutated.changed_in_place(name));
            }
            collect_expr_mutated_vars(receiver, mutated);
            collect_args_mutated_vars(args, mutated);
        }
        Expr::Call { callee, args, .. } => {
            mutated.called(callee, args);
            if let (true, Some(of)) = (is_element_drop(callee), args.first()) {
                each_holder(&of.expr, &mut |name| mutated.changed_in_place(name));
            }
            collect_args_mutated_vars(args, mutated);
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_mutated_vars(lhs, mutated);
            collect_expr_mutated_vars(rhs, mutated);
        }
        Expr::Old(expr, _)
        | Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. } => collect_expr_mutated_vars(expr, mutated),
        Expr::Closure { params, body, .. } => {
            mutated.closure(params, body);
            params.iter().for_each(|name| mutated.rebound(name));
            collect_expr_mutated_vars(body, mutated);
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, value) in fields {
                collect_expr_mutated_vars(value, mutated);
            }
        }
        Expr::VecLit { elems, .. } => {
            for elem in elems {
                collect_expr_mutated_vars(elem, mutated);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for part in parts {
                if let FormatPart::Expr(expr) = part {
                    collect_expr_mutated_vars(expr, mutated);
                }
            }
        }
        Expr::TierRpc { body, .. } => collect_loop_mutated_vars(body, mutated),
        Expr::Handle { body, arms, .. } => {
            collect_expr_mutated_vars(body, mutated);
            for arm in arms {
                arm.params.iter().for_each(|name| mutated.rebound(name));
                collect_expr_mutated_vars(&arm.body, mutated);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_expr_mutated_vars(cond, mutated);
            collect_loop_mutated_vars(then_blk, mutated);
            collect_loop_mutated_vars(else_blk, mutated);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_expr_mutated_vars(scrutinee, mutated);
            for arm in arms {
                collect_pattern_mutated_vars(&arm.pattern, mutated);
                if let Some(g) = &arm.guard {
                    collect_expr_mutated_vars(g, mutated);
                }
                collect_expr_mutated_vars(&arm.body, mutated);
            }
        }
    }
}

/// Finds the vectors of a function that have only one name.
struct VectorNames<'f> {
    pure_fns: &'f BTreeMap<String, PureFn>,
    /// How often a `let` makes a new vector of scalars with this name, and how often the name
    /// can stand for something else or give the vector another name.
    counts: BTreeMap<String, (usize, isize)>,
}

impl VectorNames<'_> {
    fn of(f: &FnDef, pure_fns: &BTreeMap<String, PureFn>) -> BTreeSet<String> {
        let counts = BTreeMap::new();
        let mut names = VectorNames { pure_fns, counts };
        f.params.iter().for_each(|p| names.rebound(&p.name));
        collect_loop_mutated_vars(&f.body, &mut names);
        let counts = names.counts.into_iter();
        let single = counts.filter(|(_, count)| *count == (1, 0));
        single.map(|(name, _)| name).collect()
    }

    fn count(&mut self, name: &str) -> &mut (usize, isize) {
        self.counts.entry(name.to_string()).or_default()
    }
}

impl MutatedVars for VectorNames<'_> {
    fn rebound(&mut self, name: &str) {
        self.count(name).1 += 1;
    }

    fn changed_in_place(&mut self, _name: &str) {}

    fn bound(&mut self, name: &str, ty: Option<&TypeExpr>, value: &Expr) {
        let of_scalars = |ty: &TypeExpr| {
            matches!(ty, TypeExpr::Named(name) if matches!(
                name.as_str(),
                "Vec" | "Vec<u64>" | "Vec<f64>" | "Vec<str>" | "Vec<u8>" | "Vec<f32>"
            ))
        };
        match value {
            Expr::MethodCall {
                receiver, method, ..
            } if receiver == "Vec"
                && (method.starts_with("new") || method.starts_with("with_capacity"))
                && ty.is_none_or(of_scalars) =>
            {
                self.count(name).0 += 1;
            }
            _ => self.rebound(name),
        }
    }

    fn method_called(&mut self, receiver: &str, method: &str) {
        let gives_no_name = matches!(
            method,
            "push"
                | "set"
                | "set_unchecked"
                | "pop"
                | "clear"
                | "reserve"
                | "sort"
                | "reverse"
                | "__drop"
        );
        if !gives_no_name && !is_readonly_method(method) {
            self.rebound(receiver);
        }
    }

    fn called(&mut self, callee: &str, args: &[CallArg]) {
        // It returns a scalar, so its parameter is no other name after the call.
        if self.pure_fns.contains_key(callee) {
            for arg in args {
                if let Expr::Var(name, _) = &arg.expr {
                    self.count(name).1 -= 1;
                }
            }
        }
    }

    fn used(&mut self, name: &str) {
        self.rebound(name);
    }
}

/// What the body of a loop changes.
struct LoopChanges<'f> {
    vars: BTreeSet<String>,
    /// The changed value can have another name, too, if it is not in one of `single_names`.
    in_place: bool,
    single_names: &'f BTreeSet<String>,
}

impl MutatedVars for LoopChanges<'_> {
    fn rebound(&mut self, name: &str) {
        self.vars.rebound(name);
    }

    fn changed_in_place(&mut self, name: &str) {
        self.vars.changed_in_place(name);
        self.in_place = true;
    }
}

impl LoopChanges<'_> {
    /// Whether `callee` is pure and gives the same value in each turn of the loop for these `args`.
    fn keep_call<'p>(
        &self,
        callee: &str,
        args: &[CallArg],
        pure_fns: &'p BTreeMap<String, PureFn>,
    ) -> Option<&'p PureFn> {
        let pure_fn = pure_fns.get(callee)?;
        let has_one_name =
            |e: &Expr| matches!(e, Expr::Var(name, _) if self.single_names.contains(name));
        let is_fixed = |(arg, reads_container): (&CallArg, &bool)| {
            arg.mode == ParamMode::Read
                && !(self.in_place && *reads_container && !has_one_name(&arg.expr))
                && self.keep_expr(&arg.expr, pure_fns)
        };
        let mut args = args.iter().zip(&pure_fn.reads_container);
        args.all(is_fixed).then_some(pure_fn)
    }

    fn keep_expr(&self, e: &Expr, pure_fns: &BTreeMap<String, PureFn>) -> bool {
        match e {
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StrLit(_, _) => true,
            Expr::Var(v, _) => !self.vars.contains(v),
            Expr::Binary { lhs, rhs, .. } => {
                self.keep_expr(lhs, pure_fns) && self.keep_expr(rhs, pure_fns)
            }
            Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => {
                self.keep_expr(expr, pure_fns)
            }
            Expr::Call { callee, args, .. } => self.keep_call(callee, args, pure_fns).is_some(),
            _ => false,
        }
    }
}

/// Walks `e` in evaluation order. Returns false after the first part that may be skipped, may leave
/// the loop, may fault or may have an effect. A hoisted call can fault, so it cannot pass such a
/// part.
fn hoist_pure_calls_in_expr(
    e: &mut Expr,
    changes: &LoopChanges,
    pure_fns: &BTreeMap<String, PureFn>,
    hoisted: &mut Vec<Stmt>,
    counter: &mut usize,
) -> bool {
    let mut walk = |e: &mut Expr| hoist_pure_calls_in_expr(e, changes, pure_fns, hoisted, counter);
    match e {
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..) => true,
        Expr::Call { callee, args, span } => {
            if let Some(pure_fn) = changes.keep_call(callee, args, pure_fns) {
                *counter += 1;
                let tmp = format!("__licm_pure_{}", *counter);
                let s = *span;
                let call_expr = std::mem::replace(e, Expr::Var(tmp.clone(), s));
                hoisted.push(Stmt::Let {
                    mutable: false,
                    name: tmp,
                    ty: Some(pure_fn.ret_ty.clone()),
                    value: call_expr,
                    span: s,
                });
                return true;
            }
            let _ = args.iter_mut().all(|a| walk(&mut a.expr));
            false
        }
        Expr::Binary {
            op: BinOp::And | BinOp::Or,
            lhs,
            ..
        } => {
            walk(lhs);
            false
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let can_fault = matches!(
                op,
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
            );
            walk(lhs) && walk(rhs) && !can_fault
        }
        Expr::Unary { op, expr, .. } => walk(expr) && *op == UnaryOp::Not,
        Expr::FieldAccess { expr, .. } => walk(expr),
        Expr::TableIndex { key, .. } => {
            walk(key);
            false
        }
        Expr::MethodCall { args, .. } => {
            let _ = args.iter_mut().all(|a| walk(&mut a.expr));
            false
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            let _ = walk(receiver) && args.iter_mut().all(|a| walk(&mut a.expr));
            false
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            fields.iter_mut().all(|(_, value)| walk(value))
        }
        _ => false,
    }
}

/// Move only a leading reduction: its first evaluation cannot pass a fault or effect.
/// Keep the original local binding so later writes to it still reset each iteration.
fn take_fixed_reduction(
    body: &mut Block,
    changes: &LoopChanges,
    counter: &mut usize,
) -> Option<Vec<Stmt>> {
    let [
        Stmt::Let {
            mutable: true,
            name,
            ty,
            value: seed,
            span,
        },
        Stmt::ForRange {
            var,
            start,
            end,
            body: inner,
            ..
        },
        ..,
    ] = body.stmts.as_mut_slice()
    else {
        return None;
    };
    let [
        Stmt::Assign {
            target: LValue::Var(target, _),
            op: AssignOp::AddAssign | AssignOp::SubAssign,
            value:
                Expr::MethodCall {
                    receiver,
                    method,
                    args,
                    ..
                },
            ..
        },
    ] = inner.stmts.as_mut_slice()
    else {
        return None;
    };
    let fixed = |e: &Expr| {
        matches!(e, Expr::IntLit(..)) || matches!(e, Expr::Var(v, _) if !changes.vars.contains(v))
    };
    if inner.tail.is_some()
        || name != target
        || name == var
        || !matches!(
            ty,
            None | Some(TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64)
        )
        || !matches!(seed, Expr::IntLit(..) | Expr::FloatLit(..))
        || !fixed(start)
        || !fixed(end)
        || changes.vars.contains(receiver)
        || (changes.in_place && !changes.single_names.contains(receiver))
        || !matches!(method.as_str(), "get" | "get_unchecked")
        || !matches!(args.as_slice(), [arg] if arg.mode == ParamMode::Read
            && matches!(&arg.expr, Expr::Var(index, _) if index == &*var))
    {
        return None;
    }

    *counter += 1;
    let tmp = format!("__licm_reduce_{}", *counter);
    *target = tmp.clone();
    let value = std::mem::replace(seed, Expr::Var(tmp.clone(), *span));
    let init = Stmt::Let {
        name: tmp,
        mutable: true,
        ty: ty.clone(),
        value,
        span: *span,
    };
    Some(vec![init, body.stmts.remove(1)])
}

fn hoist_pure_calls_in_block(
    blk: &mut Block,
    pure_fns: &BTreeMap<String, PureFn>,
    single_names: &BTreeSet<String>,
    counter: &mut usize,
    total_hoisted: &mut usize,
) {
    let orig = std::mem::take(&mut blk.stmts);
    let mut out = Vec::with_capacity(orig.len());
    for mut s in orig {
        match &mut s {
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                span,
            } => {
                hoist_pure_calls_in_block(body, pure_fns, single_names, counter, total_hoisted);
                let mut changes = LoopChanges {
                    vars: BTreeSet::from([var.clone()]),
                    in_place: false,
                    single_names,
                };
                collect_loop_mutated_vars(body, &mut changes);
                let mut hoisted = Vec::new();
                if let Some(reduction) = take_fixed_reduction(body, &changes, counter) {
                    hoisted = reduction;
                    *total_hoisted += 1;
                } else {
                    let mut walk = |e: &mut Expr| {
                        hoist_pure_calls_in_expr(e, &changes, pure_fns, &mut hoisted, counter)
                    };
                    for bs in &mut body.stmts {
                        let next_always_runs = match bs {
                            Stmt::Assign {
                                target:
                                    LValue::Index { index: at, .. } | LValue::TableField { key: at, .. },
                                value,
                                ..
                            } => {
                                let _ = walk(at) && walk(value);
                                false
                            }
                            // `+=` and `-=` can overflow.
                            Stmt::Assign { op, value, .. } => {
                                walk(value) && *op == AssignOp::Assign
                            }
                            Stmt::Let { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                                walk(value)
                            }
                            _ => false,
                        };
                        if !next_always_runs {
                            break;
                        }
                    }
                    *total_hoisted += hoisted.len();
                }
                if !hoisted.is_empty() {
                    let sp = *span;
                    let statically_non_empty = matches!(
                        (&*start, &*end),
                        (Expr::IntLit(a, _), Expr::IntLit(b, _)) if a < b
                    );
                    if statically_non_empty {
                        out.extend(hoisted);
                        out.push(s);
                    } else {
                        *counter += 1;
                        let lo_name = format!("__licm_lo_{}", *counter);
                        let hi_name = format!("__licm_hi_{}", *counter);
                        let lo_e = std::mem::replace(start, Expr::Var(lo_name.clone(), sp));
                        let hi_e = std::mem::replace(end, Expr::Var(hi_name.clone(), sp));
                        out.push(Stmt::Let {
                            mutable: false,
                            name: lo_name.clone(),
                            ty: Some(TypeExpr::U64),
                            value: lo_e,
                            span: sp,
                        });
                        out.push(Stmt::Let {
                            mutable: false,
                            name: hi_name.clone(),
                            ty: Some(TypeExpr::U64),
                            value: hi_e,
                            span: sp,
                        });
                        let mut then_stmts = hoisted;
                        then_stmts.push(s);
                        out.push(Stmt::If {
                            cond: Expr::Binary {
                                op: BinOp::Lt,
                                lhs: Box::new(Expr::Var(lo_name, sp)),
                                rhs: Box::new(Expr::Var(hi_name, sp)),
                                span: sp,
                            },
                            then_blk: Block {
                                stmts: then_stmts,
                                tail: None,
                                span: sp,
                            },
                            else_blk: None,
                            span: sp,
                        });
                    }
                    continue;
                }
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                for blk in [Some(then_blk), else_blk.as_mut()].into_iter().flatten() {
                    hoist_pure_calls_in_block(blk, pure_fns, single_names, counter, total_hoisted);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. } => {
                hoist_pure_calls_in_block(body, pure_fns, single_names, counter, total_hoisted);
            }
            _ => {}
        }
        out.push(s);
    }
    blk.stmts = out;
}

fn hoist_pure_loop_invariant_calls(m: &mut Module) -> usize {
    // The only hoisting sites are range loops. Avoid constructing a module-wide
    // purity graph until the first eligible function actually needs it.
    let mut loops = Vec::new();
    for (idx, item) in m.items.iter().enumerate() {
        let Item::Fn(f) = item else { continue };
        if !f.type_params.is_empty() || f.tier == Tier::Gpu {
            continue;
        }
        let mut found = false;
        crate::verify::smt::index::walk_block(&f.body, &mut |node| {
            found |= matches!(
                node,
                crate::verify::smt::index::Node::Stmt(Stmt::ForRange { .. })
            );
        });
        if found {
            loops.push(idx);
        }
    }
    if loops.is_empty() {
        return 0;
    }
    let pure_fns = collect_pure_scalar_fns(m);
    let any_reads_container = pure_fns.values().any(|f| f.reads_container.contains(&true));
    let (mut counter, mut total) = (0, 0);
    for idx in loops {
        if let Item::Fn(f) = &mut m.items[idx] {
            let single_names = if any_reads_container {
                VectorNames::of(f, &pure_fns)
            } else {
                BTreeSet::new()
            };
            // Protect preheader temporaries from source-level shadowing.
            let mut names = BTreeSet::new();
            collect_loop_mutated_vars(&f.body, &mut names);
            names.extend(f.params.iter().map(|p| p.name.clone()));
            if names.iter().any(|name| name.starts_with("__licm_")) {
                continue;
            }
            let (counter, total) = (&mut counter, &mut total);
            hoist_pure_calls_in_block(&mut f.body, &pure_fns, &single_names, counter, total);
        }
    }
    total
}

#[cfg(test)]
mod purity_tests {
    use super::*;

    #[test]
    fn only_invariant_vector_sums_move_under_the_nonempty_rounds_guard() {
        for (before, index, after, expected) in [
            ("", "j", "", 1),
            ("", "j + k", "", 0),
            ("", "j", "v.set(0, k);", 0),
            ("let first = 1 / k;", "j", "", 0),
        ] {
            let source = format!(
                "module m
                 fn f(v: Vec<u64>, n: u64, rounds: u64) -> u64 {{
                     let mut total: u64 = 0;
                     for k in 0..rounds {{
                         {before}
                         let mut s: u64 = 0;
                         for j in 0..n {{ s += v.get({index}); }}
                         total += s;
                         {after}
                     }}
                     total
                 }}"
            );
            let mut module = crate::parser::parse_module(&source).unwrap();
            for item in &mut module.items {
                if let Item::Fn(f) = item {
                    crate::opt::shorthand::unmark_option_reads(&mut f.body);
                }
            }
            assert_eq!(
                hoist_pure_loop_invariant_calls(&mut module),
                expected,
                "{source}"
            );
            if expected == 0 {
                continue;
            }
            let Item::Fn(f) = &module.items[0] else {
                panic!("expected function f");
            };
            let Some(Stmt::If {
                cond:
                    Expr::Binary {
                        op: BinOp::Lt,
                        lhs,
                        rhs,
                        ..
                    },
                then_blk,
                else_blk: None,
                ..
            }) = f.body.stmts.last()
            else {
                panic!("expected a nonempty range guard");
            };
            assert!(matches!(
                then_blk.stmts.as_slice(),
                [.., Stmt::ForRange { var: inner, .. }, Stmt::ForRange {
                    var: outer, start: Expr::Var(lo, _), end: Expr::Var(hi, _), ..
                }] if inner == "j" && outer == "k"
                    && matches!(&**lhs, Expr::Var(name, _) if name == lo)
                    && matches!(&**rhs, Expr::Var(name, _) if name == hi)
            ));
        }
    }

    #[test]
    fn exclusions_propagate_through_cycles_and_nested_arguments() {
        let module = crate::parser::parse_module(
            r#"module purity
fn identity(x: u64) -> u64 { x }
fn left(x: u64) -> u64 { right(x) }
fn right(x: u64) -> u64 { left(x) }
fn outer(x: u64) -> u64 { identity(a(x)) }
fn a(x: u64) -> u64 { b(x) }
fn b(x: u64) -> u64 { a(x) + leaf(x) }
fn leaf(x: u64) -> u64 { match x { 0 => 1, _ => 2, } }
"#,
        )
        .unwrap();
        let pure = collect_pure_scalar_fns(&module);
        assert_eq!(
            pure.keys().map(String::as_str).collect::<Vec<_>>(),
            ["identity", "left", "right"]
        );
    }

    #[test]
    fn a_loop_can_change_one_vector_and_keep_a_call_on_another_one() {
        for (body, hoisted) in [
            ("let w = Vec.new(); let mut v = Vec.new(); LOOP", 1),
            (
                "let mut w = Vec.new(); w.push(1); let n = size(w); let mut v = Vec.new(); LOOP w.len()",
                1,
            ),
            (
                "let w = Vec.new(); let mut v = Vec.new(); LOOP w.__drop();",
                1,
            ),
            // `w` can be another name of `v`.
            ("let mut w = Vec.new(); let mut v = w; LOOP", 0),
            ("let w = Vec.new(); let mut v = Vec.new(); v = w; LOOP", 0),
            ("let w = Vec.new(); let mut v = same(w); LOOP", 0),
            (
                "let w = Vec.new(); let p = new P { v: w }; let mut v = p.v; LOOP",
                0,
            ),
            ("let mut v = Vec.new(); let w = v; LOOP", 0),
            ("let mut v = Vec.new(); let w = same(v); LOOP", 0),
            ("let mut w = Vec.new(); let mut v = w.slice(0, 1); LOOP", 0),
            ("let w = p; let mut v = Vec.new(); LOOP", 0),
            (
                "let w = Vec.new(); let mut v = Vec.new(); for i in 0..9 { w.push(size(w)); }",
                0,
            ),
        ] {
            let body = body.replace("LOOP", "for i in 0..9 { v.push(size(w)); }");
            let source = format!(
                "module m
                 struct P {{ v: Vec<u64> }}
                 fn size(v: Vec<u64>) -> u64 {{ v.len() }}
                 fn same(v: Vec<u64>) -> Vec<u64> {{ v }}
                 fn f(p: Vec<u64>) {{ {body} }}"
            );
            let mut module = crate::parser::parse_module(&source).unwrap();
            assert_eq!(
                hoist_pure_loop_invariant_calls(&mut module),
                hoisted,
                "{body}"
            );
        }
    }
}
