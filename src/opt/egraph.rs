//! E-Graph Equality Saturation Optimizer & SoA/Metal GPU Kernel Fusion Engine.
//!
//! Eliminates traditional compiler phase-ordering traps by representing exponentially
//! many algebraically equivalent expressions simultaneously in a congruence-closed e-graph,
//! extracting the globally minimum-cost form, and fusing consecutive SoA/GPU table passes
//! into single zero-copy Metal compute kernels (`map_gpu` fusion + `map_reduce_sum_gpu`).

use crate::ast::*;
use crate::verify::check::parse_channel_elem_ty;
use crate::verify::effects::root_var;
use crate::z3_pool;
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod closed_form;
mod const_prop;
mod gpu_fusion;
mod matrix_pow;
mod u64_scope;
use closed_form::{bin, try_synthesize_closed_form_loop};
use const_prop::{count_self_calls_in_block, propagate_copies_and_constants};
use gpu_fusion::{keeps_int_type, optimize_block};
use matrix_pow::{try_synthesize_fib_matrix_fast_pow, try_synthesize_linear_recurrence_fast_pow};
use u64_scope::{u64_fns, U64Scope};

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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ENode {
    Const(i128),
    Var(String),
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

struct EGraph {
    parent: Vec<EId>,
    classes: BTreeMap<EId, Vec<ENode>>,
    memo: HashMap<ENode, EId>,
    worklist: Vec<EId>,
    /// Every variable is `u64`, so shifts and masks may replace `*`, `/` and `%`.
    unsigned: bool,
}

impl EGraph {
    fn new(unsigned: bool) -> Self {
        EGraph {
            parent: Vec::new(),
            classes: BTreeMap::new(),
            memo: HashMap::new(),
            worklist: Vec::new(),
            unsigned,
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

    fn canonicalize(&mut self, node: &ENode) -> ENode {
        match node {
            ENode::Const(c) => ENode::Const(*c),
            ENode::Var(s) => ENode::Var(s.clone()),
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

    fn add(&mut self, node: ENode) -> EId {
        let canon = self.canonicalize(&node);
        if let Some(&id) = self.memo.get(&canon) {
            return self.find(id);
        }
        let id = self.parent.len();
        self.parent.push(id);
        self.classes.insert(id, vec![canon.clone()]);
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
            let old_memo: Vec<(ENode, EId)> = self.memo.drain().collect();
            for (node, id) in old_memo {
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

    /// Run bounded equality saturation until fixed point (or 8 iterations / 256 classes cap).
    fn saturate(&mut self) {
        for _iter in 0..8 {
            if self.classes.len() > 256 {
                break;
            }
            let mut merges: Vec<(EId, ENode)> = Vec::new();
            let mut direct_unions: Vec<(EId, EId)> = Vec::new();

            let snapshot: Vec<(EId, Vec<ENode>)> =
                self.classes.iter().map(|(k, v)| (*k, v.clone())).collect();

            for (cid, nodes) in &snapshot {
                for node in nodes {
                    match *node {
                        ENode::Add(a, b) => {
                            // Constant folding
                            if let (Some(ca), Some(cb)) = (self.const_val(a), self.const_val(b)) {
                                if let Some(s) = ca.checked_add(cb) {
                                    merges.push((*cid, ENode::Const(s)));
                                }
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
                            if let Some(c2) = self.const_val(b) {
                                if let Some(anodes) = self.classes.get(&a).cloned() {
                                    for an in anodes {
                                        if let ENode::Add(x, y) = an {
                                            if let Some(c1) = self.const_val(y) {
                                                if let Some(s) = c1.checked_add(c2) {
                                                    let cs = self.add(ENode::Const(s));
                                                    merges.push((*cid, ENode::Add(x, cs)));
                                                }
                                            }
                                        }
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
                                        if ax == bx {
                                            let sum = self.add(ENode::Add(*ay, *by));
                                            merges.push((*cid, ENode::Mul(*ax, sum)));
                                        }
                                    }
                                }
                            }
                        }
                        ENode::Sub(a, b) => {
                            if let (Some(ca), Some(cb)) = (self.const_val(a), self.const_val(b)) {
                                if let Some(d) = ca.checked_sub(cb) {
                                    if d >= 0 {
                                        merges.push((*cid, ENode::Const(d)));
                                    }
                                }
                            }
                            if self.const_val(b) == Some(0) {
                                direct_unions.push((*cid, a));
                            }
                            if a == b {
                                merges.push((*cid, ENode::Const(0)));
                            }
                        }
                        ENode::Mul(a, b) => {
                            if let (Some(ca), Some(cb)) = (self.const_val(a), self.const_val(b)) {
                                if let Some(p) = ca.checked_mul(cb) {
                                    merges.push((*cid, ENode::Const(p)));
                                }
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
                            if let Some(c) = self.const_val(b).filter(|_| self.unsigned) {
                                if c > 1 && (c & (c - 1)) == 0 {
                                    let shift = c.trailing_zeros() as i128;
                                    if shift <= 60 {
                                        let cs = self.add(ENode::Const(shift));
                                        merges.push((*cid, ENode::Shl(a, cs)));
                                    }
                                }
                            }
                            // Associative constant folding: (x * c1) * c2 => x * (c1 * c2)
                            if let Some(c2) = self.const_val(b) {
                                if let Some(anodes) = self.classes.get(&a).cloned() {
                                    for an in anodes {
                                        if let ENode::Mul(x, y) = an {
                                            if let Some(c1) = self.const_val(y) {
                                                if let Some(p) = c1.checked_mul(c2) {
                                                    let cp = self.add(ENode::Const(p));
                                                    merges.push((*cid, ENode::Mul(x, cp)));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        ENode::Div(a, b) => {
                            if let (Some(ca), Some(cb)) = (self.const_val(a), self.const_val(b)) {
                                if cb != 0 {
                                    merges.push((*cid, ENode::Const(ca / cb)));
                                }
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
                            if let Some(c) = self.const_val(b).filter(|_| self.unsigned) {
                                if c > 1 && (c & (c - 1)) == 0 {
                                    let shift = c.trailing_zeros() as i128;
                                    if shift <= 60 {
                                        let cs = self.add(ENode::Const(shift));
                                        merges.push((*cid, ENode::Shr(a, cs)));
                                    }
                                }
                            }
                        }
                        ENode::Mod(a, b) => {
                            if let (Some(ca), Some(cb)) = (self.const_val(a), self.const_val(b)) {
                                if cb != 0 {
                                    merges.push((*cid, ENode::Const(ca % cb)));
                                }
                            }
                            if self.const_val(b) == Some(1) {
                                merges.push((*cid, ENode::Const(0)));
                            }
                            // Strength reduction: x % 2^k => x & (2^k - 1) (24 cycles -> 1 cycle!)
                            if let Some(c) = self.const_val(b).filter(|_| self.unsigned) {
                                if c > 1 && (c & (c - 1)) == 0 && c <= (1i128 << 60) {
                                    let mask = self.add(ENode::Const(c - 1));
                                    merges.push((*cid, ENode::BitAnd(a, mask)));
                                }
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
    }

    /// Cost-guided global extraction (hardware latency weights: Const/Var=1, Add/Sub=2, Mul=6, Div/Mod=24)
    fn extract(&mut self, root: EId, span: Span) -> (Expr, usize) {
        let mut best: BTreeMap<EId, (usize, ENode)> = BTreeMap::new();
        for _ in 0..16 {
            let mut changed = false;
            for (&cid, nodes) in &self.classes {
                for node in nodes {
                    if let Some(c) = node_cost(node, &best) {
                        let better = best.get(&cid).map(|(old, _)| c < *old).unwrap_or(true);
                        if better {
                            best.insert(cid, (c, node.clone()));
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
        let cost = best.get(&r).map(|(c, _)| *c).unwrap_or(100);
        let expr = rebuild_expr(r, &best, span, 0);
        (expr, cost)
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
        Some(ENode::Var(s)) => Expr::Var(s.clone(), span),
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

fn expr_cost(e: &Expr) -> usize {
    match e {
        Expr::IntLit(_, _) | Expr::Var(_, _) => 1,
        Expr::Binary { op, lhs, rhs, .. } => {
            let op_c = match op {
                BinOp::Shl | BinOp::Shr | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => 1,
                BinOp::Add | BinOp::Sub => 2,
                BinOp::Mul => 6,
                BinOp::Div | BinOp::Mod => 24,
                _ => 2,
            };
            op_c + expr_cost(lhs) + expr_cost(rhs)
        }
        _ => 10,
    }
}

fn lower_to_egraph(e: &Expr, eg: &mut EGraph) -> Option<EId> {
    match e {
        Expr::IntLit(v, _) => Some(eg.add(ENode::Const(*v))),
        Expr::Var(s, _) => Some(eg.add(ENode::Var(s.clone()))),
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

fn expr_node_count(e: &Expr) -> usize {
    match e {
        Expr::Binary { lhs, rhs, .. } => 1 + expr_node_count(lhs) + expr_node_count(rhs),
        Expr::Unary { expr, .. } => 1 + expr_node_count(expr),
        _ => 1,
    }
}

/// Optimize a pure arithmetic expression over `u64` variables using E-Graph equality saturation,
/// validated for mathematical equivalence via Z3 Translation Validation.
pub fn optimize_expr_egraph(expr: &Expr) -> Option<(Expr, usize, usize)> {
    optimize_int_expr(expr, true)
}

fn optimize_int_expr(expr: &Expr, unsigned: bool) -> Option<(Expr, usize, usize)> {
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
    if is_trivial_irreducible || expr_node_count(expr) > 24 {
        return None;
    }
    let before = expr_cost(expr);
    let mut eg = EGraph::new(unsigned);
    let root = lower_to_egraph(expr, &mut eg)?;
    eg.saturate();
    let (best_expr, after) = eg.extract(root, expr.span());
    let better = after < before
        && (unsigned || keeps_int_type(expr, &best_expr))
        && verify_expr_equiv_z3(expr, &best_expr, unsigned);
    better.then_some((best_expr, before, after))
}

/// Self-Verifying Compiler: Z3 Translation Validation proving `orig == opt` for all inputs!
fn verify_expr_equiv_z3(orig: &Expr, opt: &Expr, unsigned: bool) -> bool {
    let mut vars = BTreeSet::new();
    collect_expr_vars(orig, &mut vars);
    collect_expr_vars(opt, &mut vars);
    let Some(s1) = expr_to_smt(orig) else {
        return false;
    };
    let Some(s2) = expr_to_smt(opt) else {
        return false;
    };
    let mut script = String::from("(set-option :rlimit 1000000)\n");
    for v in &vars {
        script.push_str(&format!("(declare-const {} Int)\n", v));
        if unsigned {
            script.push_str(&format!("(assert (>= {} 0))\n", v));
        }
    }
    let mut divisors = Vec::new();
    collect_divisors(orig, &mut divisors);
    collect_divisors(opt, &mut divisors);
    for d in divisors {
        script.push_str(&format!("(assert (not (= {} 0)))\n", d));
    }
    script.push_str(&format!("(assert (not (= {} {})))\n(check-sat)\n", s1, s2));
    run_z3_unsat(&script)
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

fn collect_expr_vars(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::Var(s, _) => {
            out.insert(s.clone());
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_vars(lhs, out);
            collect_expr_vars(rhs, out);
        }
        _ => {}
    }
}

fn collect_divisors(e: &Expr, out: &mut Vec<String>) {
    if let Expr::Binary { op, lhs, rhs, .. } = e {
        collect_divisors(lhs, out);
        collect_divisors(rhs, out);
        if matches!(op, BinOp::Div | BinOp::Mod) {
            if let Some(rs) = expr_to_smt(rhs) {
                out.push(rs);
            }
        }
    }
}

fn expr_to_smt(e: &Expr) -> Option<String> {
    match e {
        Expr::IntLit(v, _) => Some(smt_int(*v)),
        Expr::Var(s, _) => Some(s.clone()),
        Expr::Binary { op, lhs, rhs, .. } => {
            let l = expr_to_smt(lhs)?;
            if *op == BinOp::Shl {
                if let Expr::IntLit(k, _) = rhs.as_ref() {
                    if (0..=60).contains(k) {
                        return Some(format!("(* {} {})", l, 1u64 << (*k as u32)));
                    }
                }
                return None;
            }
            if *op == BinOp::Shr {
                if let Expr::IntLit(k, _) = rhs.as_ref() {
                    if (0..=60).contains(k) {
                        return Some(format!("(div {} {})", l, 1u64 << (*k as u32)));
                    }
                }
                return None;
            }
            if *op == BinOp::BitAnd {
                if let Expr::IntLit(mask, _) = rhs.as_ref() {
                    if *mask > 0 && (*mask & (*mask + 1)) == 0 {
                        return Some(format!("(mod {} {})", l, *mask + 1));
                    }
                }
                return None;
            }
            let r = expr_to_smt(rhs)?;
            let sym = match op {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                BinOp::Div => "div",
                BinOp::Mod => "mod",
                _ => return None,
            };
            Some(format!("({} {} {})", sym, l, r))
        }
        _ => None,
    }
}

fn run_z3_unsat(script: &str) -> bool {
    use std::sync::{OnceLock, RwLock};
    static CACHE: OnceLock<RwLock<HashMap<String, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(guard) = cache.read() {
        if let Some(&res) = guard.get(script) {
            return res;
        }
    }
    let res = z3_pool::query_z3_unsat(script);
    if let Ok(mut guard) = cache.write() {
        if guard.len() < 4096 {
            guard.insert(script.to_string(), res);
        }
    }
    res
}

/// Optimize an entire Axiom module:
///   1. E-Graph equality saturation on arithmetic expressions
///   2. Auto-offload plain table `for i in 0..T.len()` loops -> Metal 3 GPU (`map_gpu` / `sum`)
///   3. SoA / Metal GPU kernel fusion (`add_all` + `map_gpu` + `sum` -> single-pass `map_reduce_sum_gpu`)
///   4. Z3-Proven O(n) & O(n^2) -> O(1) Closed-Form Loop Synthesis (linear, quadratic, nested triangular/rectangular)
///   5. Automatic pure exponential-recursion memoization (`uses {}` + >=2 self-calls -> hardware L1 `@memo`)
pub fn optimize_module(m: &mut Module) -> OptStats {
    optimize_module_inner(m, true)
}

/// Optimize a module prior to SSA-direct codegen (LLVM, ARM64, x86_64).
/// Runs AST-level Phase 1 (matrix fast-pow, auto-`@memo`), cross-function pure inlining,
/// and Phase 3 (E-Graph saturation, closed-form O(1) loops, GPU fusion), while skipping
/// the redundant `AST -> SSA -> run_pipeline -> reconstruct_ast_from_ssa` round-trip
/// because every codegen backend immediately lowers and optimizes `SsaFn` directly.
pub fn optimize_module_for_codegen(m: &mut Module) -> OptStats {
    optimize_module_inner(m, false)
}

fn optimize_module_inner(m: &mut Module, run_ssa_ast_roundtrip: bool) -> OptStats {
    let mut stats = OptStats::default();
    let table_names: BTreeSet<String> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Table(t) => Some(t.name.clone()),
            _ => None,
        })
        .collect();

    // Phase 1: Z3-verified O(log n) Matrix Fast-Pow synthesis & auto-@memo on pure tree recursion
    for item in &mut m.items {
        if let Item::Fn(f) = item {
            if try_synthesize_fib_matrix_fast_pow(f) || try_synthesize_linear_recurrence_fast_pow(f)
            {
                stats.matrix_fast_pow_synthesized += 1;
                stats.translation_validations_proven += 1;
            } else if !f.memo
                && f.type_params.is_empty()
                && f.uses.is_empty()
                && f.fails.is_empty()
                && f.params.len() == 1
                && f.params[0].mode == ParamMode::Read
                && matches!(f.params[0].ty, TypeExpr::U64 | TypeExpr::I64)
                && matches!(f.ret_ty, TypeExpr::U64 | TypeExpr::I64)
                && count_self_calls_in_block(&f.body, &f.name) >= 2
            {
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
    if run_ssa_ast_roundtrip {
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
            propagate_copies_and_constants(f, &mut stats);
            let mut scope = U64Scope::new(f, &u64_fns);
            optimize_block(&mut f.body, &table_names, &mut scope, &mut stats);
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
            | "has"
            | "bytes"
            | "find_byte"
            | "count_byte"
            | "parse_u64_at"
            | "contains"
            | "starts_with"
            | "ends_with"
            | "byte_at"
            | "eq_slice"
            | "slice_eq"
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

fn collect_pure_scalar_fns(m: &Module) -> BTreeMap<String, TypeExpr> {
    let mut pure = BTreeMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            if f.type_params.is_empty()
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
                pure.insert(f.name.clone(), f.ret_ty.clone());
            }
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

fn collect_loop_mutated_vars(blk: &Block, mutated: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        match s {
            Stmt::Let { name, value, .. } => {
                mutated.insert(name.clone());
                collect_expr_mutated_vars(value, mutated);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _)
                    | LValue::Field { base: v, .. }
                    | LValue::Index { base: v, .. } => {
                        mutated.insert(v.clone());
                    }
                    LValue::TableField { key, .. } => collect_expr_mutated_vars(key, mutated),
                }
                if let LValue::Index { index, .. } = target {
                    collect_expr_mutated_vars(index, mutated);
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
                mutated.insert(var.clone());
                collect_expr_mutated_vars(start, mutated);
                collect_expr_mutated_vars(end, mutated);
                collect_loop_mutated_vars(body, mutated);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                mutated.insert(var.clone());
                collect_expr_mutated_vars(iter, mutated);
                collect_loop_mutated_vars(body, mutated);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_loop_mutated_vars(body, mutated);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_expr_mutated_vars(t, mutated);
    }
}

fn collect_args_mutated_vars(args: &[CallArg], mutated: &mut BTreeSet<String>) {
    for a in args {
        if a.mode != ParamMode::Read {
            mutated.extend(root_var(&a.expr).map(String::from));
        }
        collect_expr_mutated_vars(&a.expr, mutated);
    }
}

fn collect_expr_mutated_vars(e: &Expr, mutated: &mut BTreeSet<String>) {
    match e {
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..)
        | Expr::Hole { .. } => {}
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if !is_readonly_method(method) {
                mutated.insert(receiver.clone());
            }
            collect_args_mutated_vars(args, mutated);
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } => {
            if !is_readonly_method(method) {
                mutated.extend(root_var(receiver).map(String::from));
            }
            collect_expr_mutated_vars(receiver, mutated);
            collect_args_mutated_vars(args, mutated);
        }
        Expr::Call { args, .. } => collect_args_mutated_vars(args, mutated),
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
        | Expr::Comptime { expr, .. }
        | Expr::Closure { body: expr, .. } => collect_expr_mutated_vars(expr, mutated),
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
                if let Some(g) = &arm.guard {
                    collect_expr_mutated_vars(g, mutated);
                }
                collect_expr_mutated_vars(&arm.body, mutated);
            }
        }
    }
}

fn expr_is_pure_loop_invariant(
    e: &Expr,
    mutated: &BTreeSet<String>,
    pure_fns: &BTreeMap<String, TypeExpr>,
) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::StrLit(_, _) => {
            true
        }
        Expr::Var(v, _) => !mutated.contains(v),
        Expr::Binary { lhs, rhs, .. } => {
            expr_is_pure_loop_invariant(lhs, mutated, pure_fns)
                && expr_is_pure_loop_invariant(rhs, mutated, pure_fns)
        }
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => {
            expr_is_pure_loop_invariant(expr, mutated, pure_fns)
        }
        Expr::Call { callee, args, .. } => {
            pure_fns.contains_key(callee)
                && args.iter().all(|a| {
                    a.mode == ParamMode::Read
                        && expr_is_pure_loop_invariant(&a.expr, mutated, pure_fns)
                })
        }
        _ => false,
    }
}

/// Walks `e` in evaluation order. Returns false at the first part that may be skipped or may
/// leave the loop: a call after it does not always run, and hoisted it could trap for nothing.
fn hoist_pure_calls_in_expr(
    e: &mut Expr,
    mutated: &BTreeSet<String>,
    pure_fns: &BTreeMap<String, TypeExpr>,
    hoisted: &mut Vec<Stmt>,
    counter: &mut usize,
) -> bool {
    let mut walk = |e: &mut Expr| hoist_pure_calls_in_expr(e, mutated, pure_fns, hoisted, counter);
    match e {
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..) => true,
        Expr::Call { callee, args, span } => {
            if let Some(rty) = pure_fns.get(callee).cloned() {
                if args.iter().all(|a| {
                    a.mode == ParamMode::Read
                        && expr_is_pure_loop_invariant(&a.expr, mutated, pure_fns)
                }) {
                    *counter += 1;
                    let tmp = format!("__licm_pure_{}", *counter);
                    let s = *span;
                    let call_expr = std::mem::replace(e, Expr::Var(tmp.clone(), s));
                    hoisted.push(Stmt::Let {
                        mutable: false,
                        name: tmp,
                        ty: Some(rty),
                        value: call_expr,
                        span: s,
                    });
                    return true;
                }
            }
            args.iter_mut().all(|a| walk(&mut a.expr))
        }
        Expr::Binary {
            op: BinOp::And | BinOp::Or,
            lhs,
            ..
        } => {
            walk(lhs);
            false
        }
        Expr::Binary { lhs, rhs, .. } => walk(lhs) && walk(rhs),
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. } => walk(expr),
        Expr::MethodCall { args, .. } => args.iter_mut().all(|a| walk(&mut a.expr)),
        Expr::MethodCallExpr { receiver, args, .. } => {
            walk(receiver) && args.iter_mut().all(|a| walk(&mut a.expr))
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            fields.iter_mut().all(|(_, value)| walk(value))
        }
        _ => false,
    }
}

fn hoist_pure_calls_in_block(
    blk: &mut Block,
    pure_fns: &BTreeMap<String, TypeExpr>,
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
                hoist_pure_calls_in_block(body, pure_fns, counter, total_hoisted);
                let mut mutated = BTreeSet::new();
                mutated.insert(var.clone());
                collect_loop_mutated_vars(body, &mut mutated);
                let mut hoisted = Vec::new();
                let mut walk = |e: &mut Expr| {
                    hoist_pure_calls_in_expr(e, &mutated, pure_fns, &mut hoisted, counter)
                };
                // Only hoist from unconditional prefix statements before any early exit / branch.
                for bs in &mut body.stmts {
                    let next_always_runs = match bs {
                        Stmt::Assign {
                            target:
                                LValue::Index { index: at, .. } | LValue::TableField { key: at, .. },
                            value,
                            ..
                        } => walk(at) && walk(value),
                        Stmt::Let { value, .. }
                        | Stmt::Assign { value, .. }
                        | Stmt::ExprStmt { expr: value, .. } => walk(value),
                        _ => false,
                    };
                    if !next_always_runs {
                        break;
                    }
                }
                if !hoisted.is_empty() {
                    *total_hoisted += hoisted.len();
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
                hoist_pure_calls_in_block(then_blk, pure_fns, counter, total_hoisted);
                if let Some(eb) = else_blk {
                    hoist_pure_calls_in_block(eb, pure_fns, counter, total_hoisted);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. } => {
                hoist_pure_calls_in_block(body, pure_fns, counter, total_hoisted);
            }
            _ => {}
        }
        out.push(s);
    }
    blk.stmts = out;
}

fn hoist_pure_loop_invariant_calls(m: &mut Module) -> usize {
    let pure_fns = collect_pure_scalar_fns(m);
    if pure_fns.is_empty() {
        return 0;
    }
    let mut counter = 0usize;
    let mut total = 0usize;
    for item in &mut m.items {
        if let Item::Fn(f) = item {
            if f.type_params.is_empty() && f.tier != Tier::Gpu {
                hoist_pure_calls_in_block(&mut f.body, &pure_fns, &mut counter, &mut total);
            }
        }
    }
    total
}

#[cfg(test)]
mod purity_tests {
    use super::*;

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
}
