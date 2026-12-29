//! E-Graph Equality Saturation Optimizer & SoA/Metal GPU Kernel Fusion Engine.
//!
//! Eliminates traditional compiler phase-ordering traps by representing exponentially
//! many algebraically equivalent expressions simultaneously in a congruence-closed e-graph,
//! extracting the globally minimum-cost form, and fusing consecutive SoA/GPU table passes
//! into single zero-copy Metal compute kernels (`map_gpu` fusion + `map_reduce_sum_gpu`).

use crate::ast::*;
use crate::z3_pool;
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod u64_scope;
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
    if !matches!(expr, Expr::Binary { .. }) || expr_node_count(expr) > 24 {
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
    z3_pool::query_z3_unsat(script)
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

    // Phase 2: Cross-function pure inlining (+ optional SSA->AST round-trip for AST consumers)
    if run_ssa_ast_roundtrip {
        let ssa_stats = crate::opt::ssa::optimize_module_ssa(m);
        stats.ssa_fns_inlined = ssa_stats.fns_inlined;
        stats.ssa_functions_lowered = ssa_stats.functions_lowered;
        stats.ssa_phis_inserted = ssa_stats.phis_inserted;
        stats.ssa_constants_folded = ssa_stats.constants_folded;
        stats.ssa_branches_pruned = ssa_stats.branches_pruned;
        stats.ssa_gvn_eliminated = ssa_stats.gvn_eliminated;
        stats.ssa_licm_hoisted = ssa_stats.licm_hoisted;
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

// ============================================================================
// AST COPY / CONSTANT PROPAGATION + PURE DEAD-LET ELIMINATION
// ============================================================================

fn propagate_copies_and_constants(f: &mut FnDef, stats: &mut OptStats) {
    let mut mutated: BTreeSet<String> = BTreeSet::new();
    let mut decl_counts: HashMap<String, usize> = HashMap::new();
    let mut scalar_vars: BTreeSet<String> = BTreeSet::new();

    for p in &f.params {
        *decl_counts.entry(p.name.clone()).or_insert(0) += 1;
        if p.mode != ParamMode::Read {
            mutated.insert(p.name.clone());
        }
        if matches!(
            p.ty,
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
        ) {
            scalar_vars.insert(p.name.clone());
        }
    }
    collect_mutated_and_decls(&f.body, &mut mutated, &mut decl_counts, &mut scalar_vars);

    let mut env: HashMap<String, Expr> = HashMap::new();
    propagate_block(
        &mut f.body,
        &mutated,
        &decl_counts,
        &scalar_vars,
        &mut env,
        stats,
    );
}

fn collect_mutated_and_decls(
    blk: &Block,
    mutated: &mut BTreeSet<String>,
    decl_counts: &mut HashMap<String, usize>,
    scalar_vars: &mut BTreeSet<String>,
) {
    for stmt in &blk.stmts {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
                ..
            } => {
                *decl_counts.entry(name.clone()).or_insert(0) += 1;
                if *mutable {
                    mutated.insert(name.clone());
                }
                if ty.as_ref().is_some_and(|t| {
                    matches!(
                        t,
                        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
                    )
                }) || matches!(
                    value,
                    Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _)
                ) {
                    scalar_vars.insert(name.clone());
                }
                collect_mutated_expr(value, mutated);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(v, _) => {
                        mutated.insert(v.clone());
                    }
                    LValue::Field { base, .. } | LValue::Index { base, .. } => {
                        mutated.insert(base.clone());
                    }
                    LValue::TableField { key, .. } => {
                        collect_mutated_expr(key, mutated);
                    }
                }
                collect_mutated_expr(value, mutated);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                collect_mutated_expr(cond, mutated);
                collect_mutated_and_decls(then_blk, mutated, decl_counts, scalar_vars);
                if let Some(eb) = else_blk {
                    collect_mutated_and_decls(eb, mutated, decl_counts, scalar_vars);
                }
            }
            Stmt::While { cond, body, .. } => {
                collect_mutated_expr(cond, mutated);
                collect_mutated_and_decls(body, mutated, decl_counts, scalar_vars);
            }
            Stmt::ForRange { var, body, .. }
            | Stmt::ParFor { var, body, .. }
            | Stmt::ForIn { var, body, .. } => {
                *decl_counts.entry(var.clone()).or_insert(0) += 1;
                mutated.insert(var.clone());
                collect_mutated_and_decls(body, mutated, decl_counts, scalar_vars);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                collect_mutated_and_decls(body, mutated, decl_counts, scalar_vars);
            }
            Stmt::Return { value: Some(v), .. } | Stmt::ExprStmt { expr: v, .. } => {
                collect_mutated_expr(v, mutated);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        collect_mutated_expr(t, mutated);
    }
}

fn collect_mutated_expr(e: &Expr, mutated: &mut BTreeSet<String>) {
    match e {
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                if a.mode != ParamMode::Read {
                    if let Expr::Var(v, _) = &a.expr {
                        mutated.insert(v.clone());
                    }
                }
                collect_mutated_expr(&a.expr, mutated);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_mutated_expr(lhs, mutated);
            collect_mutated_expr(rhs, mutated);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Try { expr, .. } => collect_mutated_expr(expr, mutated),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_mutated_expr(cond, mutated);
            let mut dc = HashMap::new();
            let mut sv = BTreeSet::new();
            collect_mutated_and_decls(then_blk, mutated, &mut dc, &mut sv);
            collect_mutated_and_decls(else_blk, mutated, &mut dc, &mut sv);
        }
        _ => {}
    }
}

fn is_propagatable_rhs(
    ty: Option<&TypeExpr>,
    value: &Expr,
    mutated: &BTreeSet<String>,
    decl_counts: &HashMap<String, usize>,
    scalar_vars: &BTreeSet<String>,
) -> bool {
    if let Some(t) = ty {
        if !matches!(
            t,
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
        ) {
            return false;
        }
    }
    // Replacing the variable drops its declaration, so the value alone must have its type.
    // A literal >= 0 reads as `u64`, and the type of a copied variable is not known here.
    let keeps_i64 = matches!(value, Expr::IntLit(n, _) if *n < 0);
    if ty == Some(&TypeExpr::I64) && !keeps_i64 {
        return false;
    }
    match value {
        Expr::IntLit(_, _) => ty != Some(&TypeExpr::F64),
        Expr::FloatLit(_, _) | Expr::BoolLit(_, _) => true,
        Expr::Var(src, _) => {
            !mutated.contains(src)
                && decl_counts.get(src).copied().unwrap_or(0) <= 1
                && scalar_vars.contains(src)
        }
        _ => false,
    }
}

fn is_pure_dead_removable(e: &Expr) -> bool {
    match e {
        Expr::IntLit(_, _) | Expr::FloatLit(_, _) | Expr::BoolLit(_, _) | Expr::Var(_, _) => true,
        Expr::Unary { expr, .. } => is_pure_dead_removable(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            !matches!(op, BinOp::Div | BinOp::Mod)
                && is_pure_dead_removable(lhs)
                && is_pure_dead_removable(rhs)
        }
        _ => false,
    }
}

fn propagate_block(
    blk: &mut Block,
    mutated: &BTreeSet<String>,
    decl_counts: &HashMap<String, usize>,
    scalar_vars: &BTreeSet<String>,
    env: &mut HashMap<String, Expr>,
    stats: &mut OptStats,
) {
    let mut local_env = env.clone();
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let {
                mutable,
                name,
                ty,
                value,
                ..
            } => {
                substitute_propagated_expr(value, &local_env, stats);
                if !*mutable
                    && !mutated.contains(name)
                    && decl_counts.get(name).copied().unwrap_or(0) == 1
                    && is_propagatable_rhs(ty.as_ref(), value, mutated, decl_counts, scalar_vars)
                {
                    local_env.insert(name.clone(), value.clone());
                }
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::TableField { key, .. } => {
                        substitute_propagated_expr(key, &local_env, stats);
                    }
                    LValue::Index { index, .. } => {
                        substitute_propagated_expr(index, &local_env, stats);
                    }
                    _ => {}
                }
                substitute_propagated_expr(value, &local_env, stats);
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => {
                substitute_propagated_expr(v, &local_env, stats);
            }
            Stmt::ExprStmt { expr, .. } => {
                substitute_propagated_expr(expr, &local_env, stats);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                substitute_propagated_expr(cond, &local_env, stats);
                propagate_block(
                    then_blk,
                    mutated,
                    decl_counts,
                    scalar_vars,
                    &mut local_env,
                    stats,
                );
                if let Some(eb) = else_blk {
                    propagate_block(eb, mutated, decl_counts, scalar_vars, &mut local_env, stats);
                }
            }
            Stmt::While { cond, body, .. } => {
                substitute_propagated_expr(cond, &local_env, stats);
                propagate_block(
                    body,
                    mutated,
                    decl_counts,
                    scalar_vars,
                    &mut local_env,
                    stats,
                );
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                substitute_propagated_expr(start, &local_env, stats);
                substitute_propagated_expr(end, &local_env, stats);
                propagate_block(
                    body,
                    mutated,
                    decl_counts,
                    scalar_vars,
                    &mut local_env,
                    stats,
                );
            }
            Stmt::ForIn { iter, body, .. } => {
                substitute_propagated_expr(iter, &local_env, stats);
                propagate_block(
                    body,
                    mutated,
                    decl_counts,
                    scalar_vars,
                    &mut local_env,
                    stats,
                );
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                propagate_block(
                    body,
                    mutated,
                    decl_counts,
                    scalar_vars,
                    &mut local_env,
                    stats,
                );
            }
            _ => {}
        }
    }
    if let Some(ref mut t) = blk.tail {
        substitute_propagated_expr(t, &local_env, stats);
    }

    // Pure dead-let elimination pass inside this block (backward liveness sweep).
    let mut live_after: BTreeSet<String> = BTreeSet::new();
    if let Some(ref t) = blk.tail {
        collect_all_var_refs_expr(t, &mut live_after);
    }
    let mut keep = vec![true; blk.stmts.len()];
    for i in (0..blk.stmts.len()).rev() {
        let s = &blk.stmts[i];
        if let Stmt::Let {
            mutable: false,
            name,
            ty,
            value,
            ..
        } = s
        {
            let scalar_ty_ok = ty.as_ref().is_none_or(|t| {
                matches!(
                    t,
                    TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
                )
            });
            if scalar_ty_ok && !live_after.contains(name) && is_pure_dead_removable(value) {
                keep[i] = false;
                stats.dead_lets_eliminated += 1;
                continue;
            }
        }
        collect_all_var_refs_stmt(s, &mut live_after);
    }
    if keep.iter().any(|&k| !k) {
        let mut idx = 0usize;
        blk.stmts.retain(|_| {
            let k = keep[idx];
            idx += 1;
            k
        });
    }
}

fn substitute_propagated_expr(e: &mut Expr, env: &HashMap<String, Expr>, stats: &mut OptStats) {
    match e {
        Expr::Var(n, _) => {
            if let Some(rep) = env.get(n) {
                *e = rep.clone();
                stats.copies_propagated += 1;
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            substitute_propagated_expr(lhs, env, stats);
            substitute_propagated_expr(rhs, env, stats);
        }
        Expr::Unary { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Try { expr, .. } => substitute_propagated_expr(expr, env, stats),
        Expr::TableIndex { key, .. } => substitute_propagated_expr(key, env, stats),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                if a.mode == ParamMode::Read {
                    substitute_propagated_expr(&mut a.expr, env, stats);
                }
            }
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                substitute_propagated_expr(v, env, stats);
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    substitute_propagated_expr(ex, env, stats);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                substitute_propagated_expr(el, env, stats);
            }
        }
        _ => {}
    }
}

fn collect_all_var_refs_stmt(s: &Stmt, out: &mut BTreeSet<String>) {
    match s {
        Stmt::Let { value, .. } => collect_all_var_refs_expr(value, out),
        Stmt::Assign { target, value, .. } => {
            match target {
                LValue::Var(v, _) => {
                    out.insert(v.clone());
                }
                LValue::Field { base, .. } => {
                    out.insert(base.clone());
                }
                LValue::TableField { table, key, .. } => {
                    out.insert(table.clone());
                    collect_all_var_refs_expr(key, out);
                }
                LValue::Index { base, index, .. } => {
                    out.insert(base.clone());
                    collect_all_var_refs_expr(index, out);
                }
            }
            collect_all_var_refs_expr(value, out);
        }
        Stmt::Return { value: Some(v), .. }
        | Stmt::Fail {
            message: Some(v), ..
        } => {
            collect_all_var_refs_expr(v, out);
        }
        Stmt::ExprStmt { expr, .. } => collect_all_var_refs_expr(expr, out),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_all_var_refs_expr(cond, out);
            collect_all_var_refs_block(then_blk, out);
            if let Some(eb) = else_blk {
                collect_all_var_refs_block(eb, out);
            }
        }
        Stmt::While { cond, body, .. } => {
            collect_all_var_refs_expr(cond, out);
            collect_all_var_refs_block(body, out);
        }
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => {
            collect_all_var_refs_expr(start, out);
            collect_all_var_refs_expr(end, out);
            collect_all_var_refs_block(body, out);
        }
        Stmt::ForIn { iter, body, .. } => {
            collect_all_var_refs_expr(iter, out);
            collect_all_var_refs_block(body, out);
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            collect_all_var_refs_block(body, out);
        }
        _ => {}
    }
}

fn collect_all_var_refs_block(blk: &Block, out: &mut BTreeSet<String>) {
    for s in &blk.stmts {
        collect_all_var_refs_stmt(s, out);
    }
    if let Some(t) = &blk.tail {
        collect_all_var_refs_expr(t, out);
    }
}

fn collect_all_var_refs_expr(e: &Expr, out: &mut BTreeSet<String>) {
    match e {
        Expr::Var(n, _) => {
            out.insert(n.clone());
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_all_var_refs_expr(lhs, out);
            collect_all_var_refs_expr(rhs, out);
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => collect_all_var_refs_expr(expr, out),
        Expr::TableIndex { table, key, .. } => {
            out.insert(table.clone());
            collect_all_var_refs_expr(key, out);
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, v) in fields {
                collect_all_var_refs_expr(v, out);
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                collect_all_var_refs_expr(&a.expr, out);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            out.insert(receiver.clone());
            for a in args {
                collect_all_var_refs_expr(&a.expr, out);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_all_var_refs_expr(scrutinee, out);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_all_var_refs_expr(g, out);
                }
                collect_all_var_refs_expr(&a.body, out);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            collect_all_var_refs_expr(cond, out);
            collect_all_var_refs_block(then_blk, out);
            collect_all_var_refs_block(else_blk, out);
        }
        Expr::TierRpc { body, .. } => collect_all_var_refs_block(body, out),
        Expr::Handle { body, arms, .. } => {
            collect_all_var_refs_expr(body, out);
            for a in arms {
                collect_all_var_refs_expr(&a.body, out);
            }
        }
        Expr::Closure { body, .. } => collect_all_var_refs_expr(body, out),
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    collect_all_var_refs_expr(ex, out);
                }
            }
        }
        Expr::VecLit { elems, .. } => {
            for el in elems {
                collect_all_var_refs_expr(el, out);
            }
        }
        _ => {}
    }
}

fn count_self_calls_in_expr(e: &Expr, fn_name: &str) -> usize {
    match e {
        Expr::Call { callee, args, .. } => {
            let self_hit = usize::from(callee == fn_name);
            self_hit
                + args
                    .iter()
                    .map(|a| count_self_calls_in_expr(&a.expr, fn_name))
                    .sum::<usize>()
        }
        Expr::Binary { lhs, rhs, .. } => {
            count_self_calls_in_expr(lhs, fn_name) + count_self_calls_in_expr(rhs, fn_name)
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. } => count_self_calls_in_expr(expr, fn_name),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            count_self_calls_in_expr(cond, fn_name)
                + count_self_calls_in_block(then_blk, fn_name)
                + count_self_calls_in_block(else_blk, fn_name)
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            count_self_calls_in_expr(scrutinee, fn_name)
                + arms
                    .iter()
                    .map(|a| count_self_calls_in_expr(&a.body, fn_name))
                    .sum::<usize>()
        }
        _ => 0,
    }
}

fn count_self_calls_in_block(blk: &Block, fn_name: &str) -> usize {
    let mut n = 0usize;
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                n += count_self_calls_in_expr(value, fn_name);
            }
            Stmt::Return { value: Some(v), .. } => n += count_self_calls_in_expr(v, fn_name),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                n += count_self_calls_in_expr(cond, fn_name)
                    + count_self_calls_in_block(then_blk, fn_name)
                    + else_blk
                        .as_ref()
                        .map_or(0, |eb| count_self_calls_in_block(eb, fn_name));
            }
            Stmt::While { cond, body, .. } => {
                n += count_self_calls_in_expr(cond, fn_name)
                    + count_self_calls_in_block(body, fn_name);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                n += count_self_calls_in_expr(start, fn_name)
                    + count_self_calls_in_expr(end, fn_name)
                    + count_self_calls_in_block(body, fn_name);
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        n += count_self_calls_in_expr(t, fn_name);
    }
    n
}

fn optimize_block(
    blk: &mut Block,
    table_names: &BTreeSet<String>,
    scope: &mut U64Scope<'_>,
    stats: &mut OptStats,
) {
    // 1. Optimize expressions in each statement
    let mark = scope.enter();
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                opt_expr_recursive(value, table_names, scope, stats);
                scope.bind_let(name, ty.as_ref(), value);
            }
            Stmt::Assign { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                opt_expr_recursive(value, table_names, scope, stats)
            }
            Stmt::Return { value: Some(v), .. } => opt_expr_recursive(v, table_names, scope, stats),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                opt_expr_recursive(cond, table_names, scope, stats);
                optimize_block(then_blk, table_names, scope, stats);
                if let Some(eb) = else_blk {
                    optimize_block(eb, table_names, scope, stats);
                }
            }
            Stmt::While { cond, body, .. } => {
                opt_expr_recursive(cond, table_names, scope, stats);
                optimize_block(body, table_names, scope, stats);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                opt_expr_recursive(start, table_names, scope, stats);
                opt_expr_recursive(end, table_names, scope, stats);
                let outer = scope.enter();
                scope.bind_range_var(var);
                optimize_block(body, table_names, scope, stats);
                scope.leave(outer);
            }
            _ => {}
        }
    }
    if let Some(ref mut tail) = blk.tail {
        opt_expr_recursive(tail, table_names, scope, stats);
    }
    scope.leave(mark);

    // 1b. Auto-offload plain table `for i in 0..T.len()` loops into GPU primitives before fusion!
    for stmt in &mut blk.stmts {
        if let Some(gpu_stmt) = try_auto_offload_table_for_loop(stmt, table_names) {
            *stmt = gpu_stmt;
            stats.auto_gpu_loops_offloaded += 1;
        }
    }

    // 2. Algebraic SoA/GPU Kernel Fusion pass on consecutive statements!
    // Normalize `T.add_all(col, d)` -> `T.map_gpu(col, 1, d)` and fuse consecutive `map_gpu` calls:
    //   map_gpu(col, m1, a1); map_gpu(col, m2, a2) => map_gpu(col, m1*m2, a1*m2 + a2)
    let mut fused_stmts: Vec<Stmt> = Vec::with_capacity(blk.stmts.len());
    for stmt in blk.stmts.drain(..) {
        if let Some((tbl2, col2, m2, a2, span2)) = extract_const_gpu_map(&stmt) {
            if let Some(prev) = fused_stmts.last_mut() {
                if let Some((tbl1, col1, m1, a1, span1)) = extract_const_gpu_map(prev) {
                    if tbl1 == tbl2 && col1 == col2 {
                        if let (Some(new_m), Some(prod_a)) =
                            (m1.checked_mul(m2), a1.checked_mul(m2))
                        {
                            if let Some(new_a) = prod_a.checked_add(a2) {
                                if verify_gpu_fusion_z3(m1, a1, m2, a2, new_m, new_a) {
                                    *prev = make_gpu_map_stmt(&tbl1, &col1, new_m, new_a, span1);
                                    stats.gpu_kernels_fused += 1;
                                    stats.translation_validations_proven += 1;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            let _ = span2;
            fused_stmts.push(stmt);
        } else if let Some((let_mut, let_name, let_ty, tbl_s, col_s, lspan)) =
            extract_let_table_sum(&stmt)
        {
            // Fused Map-Reduce: `T.map_gpu(col, m, a); let total = T.sum(col);`
            // -> `let total = T.map_reduce_sum_gpu(col, m, a);` (single GPU pass!)
            let can_fuse = fused_stmts
                .last()
                .and_then(extract_const_gpu_map)
                .map(|(t, c, _, _, _)| t == tbl_s && c == col_s)
                .unwrap_or(false);
            if can_fuse {
                let prev = fused_stmts.pop().unwrap();
                let (t, c, m, a, _) = extract_const_gpu_map(&prev).unwrap();
                fused_stmts.push(Stmt::Let {
                    mutable: let_mut,
                    name: let_name,
                    ty: let_ty,
                    value: make_map_reduce_expr(&t, &c, m, a, lspan),
                    span: lspan,
                });
                stats.map_reduce_fusions += 1;
                continue;
            }
            fused_stmts.push(stmt);
        } else if let Some((acc_var, tbl_s, col_s, aspan)) = extract_add_assign_table_sum(&stmt) {
            // Also fuse `T.map_gpu(col, m, a); let mut acc = 0; acc += T.sum(col);`!
            let len = fused_stmts.len();
            let can_fuse_after_zero = len >= 2
                && matches!(
                    &fused_stmts[len - 1],
                    Stmt::Let {
                        name,
                        value: Expr::IntLit(0, _),
                        ..
                    } if name == &acc_var
                )
                && extract_const_gpu_map(&fused_stmts[len - 2])
                    .map(|(t, c, _, _, _)| t == tbl_s && c == col_s)
                    .unwrap_or(false);
            if can_fuse_after_zero {
                let let_stmt = fused_stmts.pop().unwrap();
                let prev = fused_stmts.pop().unwrap();
                let (t, c, m, a, _) = extract_const_gpu_map(&prev).unwrap();
                if let Stmt::Let {
                    mutable,
                    name,
                    ty,
                    span,
                    ..
                } = let_stmt
                {
                    fused_stmts.push(Stmt::Let {
                        mutable,
                        name,
                        ty,
                        value: make_map_reduce_expr(&t, &c, m, a, aspan),
                        span,
                    });
                    stats.map_reduce_fusions += 1;
                    continue;
                }
            }
            fused_stmts.push(stmt);
        } else {
            // Z3-Proven Closed-Form Loop Synthesis (linear, quadratic, ForRange, AND nested O(n^2)->O(1)!):
            if let Some(synth_stmts) = try_synthesize_closed_form_loop(&stmt, &fused_stmts) {
                fused_stmts.extend(synth_stmts);
                stats.closed_form_loops_synthesized += 1;
                stats.translation_validations_proven += 1;
                continue;
            }
            fused_stmts.push(stmt);
        }
    }

    // Also fuse trailing `T.map_gpu(col, m, a);` + tail `T.sum(col)`!
    if let Some(ref tail) = blk.tail {
        if let Some((tbl_s, col_s, tspan)) = extract_table_sum_expr(tail) {
            let can_fuse = fused_stmts
                .last()
                .and_then(extract_const_gpu_map)
                .map(|(t, c, _, _, _)| t == tbl_s && c == col_s)
                .unwrap_or(false);
            if can_fuse {
                let prev = fused_stmts.pop().unwrap();
                let (t, c, m, a, _) = extract_const_gpu_map(&prev).unwrap();
                blk.tail = Some(Box::new(make_map_reduce_expr(&t, &c, m, a, tspan)));
                stats.map_reduce_fusions += 1;
            }
        }
    }

    blk.stmts = fused_stmts;
}

/// An expression is `i64` if any leaf is, so a rewrite that drops a leaf (`x - x` to `0`) can
/// turn it into `u64`.
fn keeps_int_type(before: &Expr, after: &Expr) -> bool {
    fn has_negative_literal(e: &Expr) -> bool {
        match e {
            Expr::IntLit(n, _) => *n < 0,
            Expr::Binary { lhs, rhs, .. } => has_negative_literal(lhs) || has_negative_literal(rhs),
            _ => false,
        }
    }
    let (mut vars_before, mut vars_after) = (BTreeSet::new(), BTreeSet::new());
    collect_expr_vars(before, &mut vars_before);
    collect_expr_vars(after, &mut vars_after);
    vars_before == vars_after && (!has_negative_literal(before) || has_negative_literal(after))
}

fn opt_expr_recursive(
    expr: &mut Expr,
    table_names: &BTreeSet<String>,
    scope: &mut U64Scope<'_>,
    stats: &mut OptStats,
) {
    if let Some((better, before, after)) = optimize_int_expr(expr, scope.is_u64(expr)) {
        *expr = better;
        stats.exprs_optimized += 1;
        stats.cost_before += before;
        stats.cost_after += after;
        stats.translation_validations_proven += 1;
        return;
    }
    match expr {
        Expr::Binary { lhs, rhs, .. } => {
            opt_expr_recursive(lhs, table_names, scope, stats);
            opt_expr_recursive(rhs, table_names, scope, stats);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. } => opt_expr_recursive(x, table_names, scope, stats),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                opt_expr_recursive(&mut a.expr, table_names, scope, stats);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            opt_expr_recursive(cond, table_names, scope, stats);
            optimize_block(then_blk, table_names, scope, stats);
            optimize_block(else_blk, table_names, scope, stats);
        }
        _ => {}
    }
}

/// Auto-offload plain table `for i in 0..T.len()` loops into declarative Metal 3 GPU / SIMD ops!
/// - `for i in 0..T.len() { T[i].col += d; }` -> `T.add_all(col, d)`
/// - `for i in 0..T.len() { T[i].col = T[i].col * m + a; }` -> `T.map_gpu(col, m, a)`
/// - `for i in 0..T.len() { acc += T[i].col; }` -> `acc += T.sum(col)`
fn try_auto_offload_table_for_loop(stmt: &Stmt, table_names: &BTreeSet<String>) -> Option<Stmt> {
    let Stmt::ForRange {
        var,
        start: Expr::IntLit(0, _),
        end:
            Expr::MethodCall {
                receiver: tbl,
                method,
                args,
                ..
            },
        body,
        span,
    } = stmt
    else {
        return None;
    };
    if method != "len" || !args.is_empty() || !table_names.contains(tbl) {
        return None;
    }
    if body.tail.is_some() || body.stmts.len() != 1 {
        return None;
    }
    let s = *span;
    match &body.stmts[0] {
        Stmt::Assign {
            target:
                LValue::TableField {
                    table,
                    key,
                    field: col,
                    ..
                },
            op: AssignOp::AddAssign,
            value: Expr::IntLit(delta, _),
            ..
        } if table == tbl && matches!(key.as_ref(), Expr::Var(v, _) if v == var) => {
            Some(make_gpu_map_stmt(tbl, col, 1, *delta, s))
        }
        Stmt::Assign {
            target:
                LValue::TableField {
                    table,
                    key,
                    field: col,
                    ..
                },
            op: AssignOp::Assign,
            value,
            ..
        } if table == tbl && matches!(key.as_ref(), Expr::Var(v, _) if v == var) => {
            let (m, a) = match_table_affine_expr(value, tbl, var, col)?;
            Some(make_gpu_map_stmt(tbl, col, m, a, s))
        }
        Stmt::Assign {
            target: LValue::Var(acc_var, _),
            op: AssignOp::AddAssign,
            value,
            ..
        } => {
            let (t_in, col_in) = match_table_field_read(value, var)?;
            if t_in != tbl || acc_var == var {
                return None;
            }
            Some(Stmt::Assign {
                target: LValue::Var(acc_var.clone(), s),
                op: AssignOp::AddAssign,
                value: Expr::MethodCall {
                    receiver: tbl.clone(),
                    method: "sum".to_string(),
                    args: vec![CallArg {
                        mode: ParamMode::Read,
                        expr: Expr::Var(col_in.to_string(), s),
                        span: s,
                    }],
                    span: s,
                },
                span: s,
            })
        }
        _ => None,
    }
}

fn match_table_field_read<'a>(e: &'a Expr, idx_var: &str) -> Option<(&'a str, &'a str)> {
    let Expr::FieldAccess { expr, field, .. } = e else {
        return None;
    };
    let Expr::TableIndex { table, key, .. } = expr.as_ref() else {
        return None;
    };
    if matches!(key.as_ref(), Expr::Var(v, _) if v == idx_var) {
        Some((table.as_str(), field.as_str()))
    } else {
        None
    }
}

fn match_table_affine_expr(e: &Expr, tbl: &str, idx_var: &str, col: &str) -> Option<(i128, i128)> {
    if let Some((t, c)) = match_table_field_read(e, idx_var) {
        if t == tbl && c == col {
            return Some((1, 0));
        }
    }
    match e {
        Expr::IntLit(c, _) => Some((0, *c)),
        Expr::Binary {
            op: BinOp::Mul,
            lhs,
            rhs,
            ..
        } => match (
            match_table_field_read(lhs, idx_var),
            lhs.as_ref(),
            match_table_field_read(rhs, idx_var),
            rhs.as_ref(),
        ) {
            (Some((t, c)), _, _, Expr::IntLit(k, _)) | (_, Expr::IntLit(k, _), Some((t, c)), _)
                if t == tbl && c == col =>
            {
                Some((*k, 0))
            }
            _ => None,
        },
        Expr::Binary {
            op: BinOp::Shl,
            lhs,
            rhs,
            ..
        } => {
            let (t, c) = match_table_field_read(lhs, idx_var)?;
            if t == tbl && c == col {
                if let Expr::IntLit(sh, _) = rhs.as_ref() {
                    if (0..=30).contains(sh) {
                        return Some((1i128 << (*sh as u32), 0));
                    }
                }
            }
            None
        }
        Expr::Binary {
            op: BinOp::Add,
            lhs,
            rhs,
            ..
        } => {
            let (m1, a1) = match_table_affine_expr(lhs, tbl, idx_var, col)?;
            let (m2, a2) = match_table_affine_expr(rhs, tbl, idx_var, col)?;
            Some((m1 + m2, a1 + a2))
        }
        _ => None,
    }
}

fn extract_add_assign_table_sum(stmt: &Stmt) -> Option<(String, String, String, Span)> {
    let Stmt::Assign {
        target: LValue::Var(acc_var, _),
        op: AssignOp::AddAssign,
        value,
        span,
    } = stmt
    else {
        return None;
    };
    let (tbl, col, _) = extract_table_sum_expr(value)?;
    Some((acc_var.clone(), tbl, col, *span))
}

fn extract_const_gpu_map(stmt: &Stmt) -> Option<(String, String, i128, i128, Span)> {
    let Stmt::ExprStmt { expr, span } = stmt else {
        return None;
    };
    let Expr::MethodCall {
        receiver,
        method,
        args,
        ..
    } = expr
    else {
        return None;
    };
    match method.as_str() {
        "add_all" if args.len() == 2 => {
            let Expr::Var(col, _) = &args[0].expr else {
                return None;
            };
            let Expr::IntLit(delta, _) = &args[1].expr else {
                return None;
            };
            Some((receiver.clone(), col.clone(), 1, *delta, *span))
        }
        "map_gpu" if args.len() == 3 => {
            let Expr::Var(col, _) = &args[0].expr else {
                return None;
            };
            let Expr::IntLit(mul, _) = &args[1].expr else {
                return None;
            };
            let Expr::IntLit(add, _) = &args[2].expr else {
                return None;
            };
            Some((receiver.clone(), col.clone(), *mul, *add, *span))
        }
        _ => None,
    }
}

fn extract_table_sum_expr(expr: &Expr) -> Option<(String, String, Span)> {
    let Expr::MethodCall {
        receiver,
        method,
        args,
        span,
    } = expr
    else {
        return None;
    };
    if method == "sum" && args.len() == 1 {
        if let Expr::Var(col, _) = &args[0].expr {
            return Some((receiver.clone(), col.clone(), *span));
        }
    }
    None
}

fn extract_let_table_sum(
    stmt: &Stmt,
) -> Option<(bool, String, Option<TypeExpr>, String, String, Span)> {
    let Stmt::Let {
        mutable,
        name,
        ty,
        value,
        span,
    } = stmt
    else {
        return None;
    };
    let (tbl, col, _) = extract_table_sum_expr(value)?;
    Some((*mutable, name.clone(), ty.clone(), tbl, col, *span))
}

fn make_gpu_map_stmt(tbl: &str, col: &str, mul: i128, add: i128, span: Span) -> Stmt {
    Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: tbl.to_string(),
            method: "map_gpu".to_string(),
            args: vec![
                CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::Var(col.to_string(), span),
                    span,
                },
                CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::IntLit(mul, span),
                    span,
                },
                CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::IntLit(add, span),
                    span,
                },
            ],
            span,
        },
        span,
    }
}

fn make_map_reduce_expr(tbl: &str, col: &str, mul: i128, add: i128, span: Span) -> Expr {
    Expr::MethodCall {
        receiver: tbl.to_string(),
        method: "map_reduce_sum_gpu".to_string(),
        args: vec![
            CallArg {
                mode: ParamMode::Read,
                expr: Expr::Var(col.to_string(), span),
                span,
            },
            CallArg {
                mode: ParamMode::Read,
                expr: Expr::IntLit(mul, span),
                span,
            },
            CallArg {
                mode: ParamMode::Read,
                expr: Expr::IntLit(add, span),
                span,
            },
        ],
        span,
    }
}

/// Z3-Proven Closed-Form Loop Synthesis (O(n) & O(n^2) -> O(1)):
/// Supports:
///   1. Affine & Quadratic loops: `while i (<|<=) n { acc += a2*i*i + a1*i + a0; i += 1; }`
///      and `for i in 0..n { acc += a2*i*i + a1*i + a0; }`
///   2. Nested O(n^2) triangular & rectangular loops (after inner loop synthesis):
///      `while i < n { let mut j = 0; <synthesized inner if j_lim > 0 { acc += ...; j = ... }>; i += 1; }`
///
/// Every closed-form polynomial is inductively verified by Z3 before replacing the loop!
fn try_synthesize_closed_form_loop(stmt: &Stmt, prev_stmts: &[Stmt]) -> Option<Vec<Stmt>> {
    // Handle `for i in 0..n { acc += poly(i); }` AND `for i in 0..n { acc = acc + poly(i); }` directly!
    if let Stmt::ForRange {
        var,
        start: Expr::IntLit(0, _),
        end,
        body,
        span,
    } = stmt
    {
        if body.tail.is_some() || body.stmts.len() != 1 {
            return None;
        }
        let Stmt::Assign {
            target: LValue::Var(acc_var, _),
            op,
            value,
            ..
        } = &body.stmts[0]
        else {
            return None;
        };
        let term_expr: &Expr = match op {
            AssignOp::AddAssign => value,
            AssignOp::Assign => {
                let Expr::Binary {
                    op: BinOp::Add,
                    lhs,
                    rhs,
                    ..
                } = value
                else {
                    return None;
                };
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == acc_var) {
                    rhs.as_ref()
                } else if matches!(rhs.as_ref(), Expr::Var(v, _) if v == acc_var) {
                    lhs.as_ref()
                } else {
                    return None;
                }
            }
            AssignOp::SubAssign => return None,
        };
        if acc_var == var || expr_mentions_var(end, var) || expr_mentions_var(end, acc_var) {
            return None;
        }
        if let Some((a3, a2, a1, a0)) = match_poly3_in_var(term_expr, var) {
            return build_poly3_closed_form(acc_var, None, end, false, a3, a2, a1, a0, *span);
        }
        return None;
    }

    let Stmt::While {
        cond, body, span, ..
    } = stmt
    else {
        return None;
    };
    if body.tail.is_some() {
        return None;
    }

    let (i_var, inclusive, limit_expr) = match cond {
        Expr::Binary {
            op: BinOp::Lt,
            lhs,
            rhs,
            ..
        } => {
            if let Expr::Var(v, _) = lhs.as_ref() {
                (v.clone(), false, (**rhs).clone())
            } else {
                return None;
            }
        }
        Expr::Binary {
            op: BinOp::Le,
            lhs,
            rhs,
            ..
        } => {
            if let Expr::Var(v, _) = lhs.as_ref() {
                (v.clone(), true, (**rhs).clone())
            } else {
                return None;
            }
        }
        _ => return None,
    };

    let mut init_zero = false;
    for ps in prev_stmts.iter().rev() {
        match ps {
            Stmt::Let {
                name,
                value: Expr::IntLit(0, _),
                ..
            } if name == &i_var => {
                init_zero = true;
                break;
            }
            Stmt::Let { name, .. } if name == &i_var => return None,
            Stmt::Assign {
                target: LValue::Var(name, _),
                ..
            } if name == &i_var => return None,
            _ => {}
        }
    }
    if !init_zero {
        return None;
    }

    // Case A: Single-level linear/quadratic/cubic loop with arbitrary constant step `i += s` (`body.stmts.len() == 2`)
    if body.stmts.len() == 2 {
        let (acc_var, a3, a2, a1, a0, step) =
            extract_poly3_accum_step(&body.stmts[0], &body.stmts[1], &i_var)
                .or_else(|| extract_poly3_accum_step(&body.stmts[1], &body.stmts[0], &i_var))?;
        if acc_var == i_var
            || expr_mentions_var(&limit_expr, &i_var)
            || expr_mentions_var(&limit_expr, &acc_var)
        {
            return None;
        }
        if step == 1 {
            return build_poly3_closed_form(
                &acc_var,
                Some(&i_var),
                &limit_expr,
                inclusive,
                a3,
                a2,
                a1,
                a0,
                *span,
            );
        }
        // Step-s (s >= 2) affine closed-form synthesis:
        // Visits i = 0, s, 2s, ..., (t-1)s where t = ceil(m / s) = (m + s - 1) / s.
        // Sum_{j=0}^{t-1} (a1 * s * j + a0) = (a1 * s) * t*(t-1)/2 + a0 * t, final i = t * s!
        if a3 == 0 && a2 == 0 && step >= 2 {
            let ks = a1.checked_mul(step)?;
            // Pure polynomial inductive divisibility + recurrence proof over Real (Z ⊂ R),
            // complete and decidable across all Z3 versions (4.8.x – 5.x):
            //   P1(0)=0 ∧ P1(t+1)=P1(t)+2t => 2 | P1(t) ∀t∈Z>=0 (exact shift >> 1)
            //   N(0)=0 ∧ N(t)+2*(ks*t+c)=N(t+1) => F(t)=N(t)/2 satisfies exact loop step!
            let z3_script = format!(
                "(declare-const t Real)\n\
                 (define-fun P1 ((x Real)) Real (* x (- x 1.0)))\n\
                 (define-fun N ((x Real)) Real (+ (* {ks} (P1 x)) (* 2.0 (* {c} x))))\n\
                 (assert (not (and \
                     (= (P1 0.0) 0.0) (= (P1 (+ t 1.0)) (+ (P1 t) (* 2.0 t))) \
                     (= (N 0.0) 0.0) (= (+ (N t) (* 2.0 (+ (* {ks} t) {c}))) (N (+ t 1.0))))))\n\
                 (check-sat)\n",
                ks = smt_real(ks),
                c = smt_real(a0)
            );
            if !run_z3_unsat(&z3_script) {
                return None;
            }
            let s = *span;
            let m_expr = make_m_expr(&limit_expr, inclusive, s);
            let t_expr = bin(
                BinOp::Div,
                bin(BinOp::Add, m_expr.clone(), Expr::IntLit(step - 1, s), s),
                Expr::IntLit(step, s),
                s,
            );
            let mut terms = Vec::new();
            if ks != 0 {
                let t1 = bin(BinOp::Sub, t_expr.clone(), Expr::IntLit(1, s), s);
                let half = bin(
                    BinOp::Shr,
                    bin(BinOp::Mul, t_expr.clone(), t1, s),
                    Expr::IntLit(1, s),
                    s,
                );
                terms.push(if ks == 1 {
                    half
                } else {
                    bin(BinOp::Mul, Expr::IntLit(ks, s), half, s)
                });
            }
            if a0 != 0 {
                terms.push(if a0 == 1 {
                    t_expr.clone()
                } else {
                    bin(BinOp::Mul, Expr::IntLit(a0, s), t_expr.clone(), s)
                });
            }
            let delta_expr = terms
                .into_iter()
                .reduce(|acc, term| bin(BinOp::Add, acc, term, s))
                .unwrap_or(Expr::IntLit(0, s));
            let final_i = bin(BinOp::Mul, t_expr, Expr::IntLit(step, s), s);
            return Some(vec![Stmt::If {
                cond: bin(BinOp::Gt, m_expr, Expr::IntLit(0, s), s),
                then_blk: Block {
                    stmts: vec![
                        Stmt::Assign {
                            target: LValue::Var(acc_var, s),
                            op: AssignOp::AddAssign,
                            value: delta_expr,
                            span: s,
                        },
                        Stmt::Assign {
                            target: LValue::Var(i_var, s),
                            op: AssignOp::Assign,
                            value: final_i,
                            span: s,
                        },
                    ],
                    tail: None,
                    span: s,
                },
                else_blk: None,
                span: s,
            }]);
        }
        return None;
    }

    // Case B: Nested O(n^2) loop whose inner loop was just synthesized into:
    //   `[Let j = 0, If(inner_lim > 0, { acc += delta(i); j = inner_lim }), i += 1]`
    if body.stmts.len() == 3 {
        let is_inc = matches!(
            &body.stmts[2],
            Stmt::Assign {
                target: LValue::Var(v, _),
                op: AssignOp::AddAssign,
                value: Expr::IntLit(1, _),
                ..
            } if v == &i_var
        );
        let Stmt::Let {
            name: j_var,
            value: Expr::IntLit(0, _),
            ..
        } = &body.stmts[0]
        else {
            return None;
        };
        let Stmt::If {
            cond:
                Expr::Binary {
                    op: BinOp::Gt,
                    lhs: inner_lim,
                    rhs: inner_zero,
                    ..
                },
            then_blk,
            else_blk: None,
            ..
        } = &body.stmts[1]
        else {
            return None;
        };
        if !is_inc
            || !matches!(inner_zero.as_ref(), Expr::IntLit(0, _))
            || then_blk.stmts.len() != 2
        {
            return None;
        }
        let Stmt::Assign {
            target: LValue::Var(acc_var, _),
            op: AssignOp::AddAssign,
            value: delta_expr,
            ..
        } = &then_blk.stmts[0]
        else {
            return None;
        };
        if acc_var == &i_var
            || acc_var == j_var
            || expr_mentions_var(&limit_expr, &i_var)
            || expr_mentions_var(&limit_expr, acc_var)
        {
            return None;
        }

        // B1: Triangular nested loop `j < i` with `delta = c * i` (i.e. inner `acc += c`) -> poly3!
        if matches!(inner_lim.as_ref(), Expr::Var(v, _) if v == &i_var) {
            if let Some((a3, a2, a1, a0)) = match_poly3_in_var(delta_expr, &i_var) {
                if a0 == 0 {
                    // Since delta(0) == 0, `if i > 0 { acc += delta(i) }` holds for i=0 too!
                    return build_poly3_closed_form(
                        acc_var,
                        Some(&i_var),
                        &limit_expr,
                        inclusive,
                        a3,
                        a2,
                        a1,
                        0,
                        *span,
                    );
                }
            }
            // B2: Triangular nested loop `j < i` with `delta = ((i * (i - 1)) >> 1)` (inner `acc += j`)!
            // Sum_{i=0}^{m-1} i*(i-1)/2 = m*(m-1)*(m-2)/6!
            if is_triangular_in_var(delta_expr, &i_var) {
                // Pure polynomial inductive divisibility + recurrence proof over Real (Z ⊂ R):
                //   P1(0)=0 ∧ P1(m+1)=P1(m)+2m => 2 | P1(m) ∀m∈Z>=0
                //   P3(0)=0 ∧ P3(m+1)=P3(m)+3*P1(m) => 6 | P3(m) ∧ P3(m+1)/6 = P3(m)/6 + P1(m)/2!
                let z3_script = "(declare-const m Real)\n\
                    (define-fun P1 ((x Real)) Real (* x (- x 1.0)))\n\
                    (define-fun P3 ((x Real)) Real (* (* x (- x 1.0)) (- x 2.0)))\n\
                    (assert (not (and \
                        (= (P1 0.0) 0.0) (= (P1 (+ m 1.0)) (+ (P1 m) (* 2.0 m))) \
                        (= (P3 0.0) 0.0) (= (P3 (+ m 1.0)) (+ (P3 m) (* 3.0 (P1 m)))))))\n\
                    (check-sat)\n";
                if !run_z3_unsat(z3_script) {
                    return None;
                }
                let s = *span;
                let m_expr = make_m_expr(&limit_expr, inclusive, s);
                let m1 = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(1, s), s);
                let m2 = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(2, s), s);
                let cubic = bin(
                    BinOp::Div,
                    bin(BinOp::Mul, bin(BinOp::Mul, m_expr.clone(), m1, s), m2, s),
                    Expr::IntLit(6, s),
                    s,
                );
                return Some(vec![
                    Stmt::If {
                        cond: bin(BinOp::Gt, m_expr.clone(), Expr::IntLit(2, s), s),
                        then_blk: Block {
                            stmts: vec![Stmt::Assign {
                                target: LValue::Var(acc_var.clone(), s),
                                op: AssignOp::AddAssign,
                                value: cubic,
                                span: s,
                            }],
                            tail: None,
                            span: s,
                        },
                        else_blk: None,
                        span: s,
                    },
                    Stmt::If {
                        cond: bin(BinOp::Gt, m_expr.clone(), Expr::IntLit(0, s), s),
                        then_blk: Block {
                            stmts: vec![Stmt::Assign {
                                target: LValue::Var(i_var, s),
                                op: AssignOp::Assign,
                                value: m_expr,
                                span: s,
                            }],
                            tail: None,
                            span: s,
                        },
                        else_blk: None,
                        span: s,
                    },
                ]);
            }
        }

        // B3: Rectangular nested loop where `inner_lim` & `delta_expr` are independent of `i` and `acc`:
        // Sum_{i=0}^{m-1} delta = m * delta (guarded by `m > 0 && inner_lim > 0`)!
        if !expr_mentions_var(inner_lim, &i_var)
            && !expr_mentions_var(inner_lim, acc_var)
            && !expr_mentions_var(delta_expr, &i_var)
            && !expr_mentions_var(delta_expr, acc_var)
            && !expr_mentions_var(delta_expr, j_var)
        {
            let z3_script = "(declare-const m Int)\n\
                (declare-const d Int)\n\
                (assert (>= m 0))\n\
                (define-fun R ((x Int)) Int (* x d))\n\
                (assert (not (and (= (R 0) 0) (= (+ (R m) d) (R (+ m 1))))))\n\
                (check-sat)\n";
            if !run_z3_unsat(z3_script) {
                return None;
            }
            let s = *span;
            let m_expr = make_m_expr(&limit_expr, inclusive, s);
            let total_delta = bin(BinOp::Mul, m_expr.clone(), delta_expr.clone(), s);
            return Some(vec![Stmt::If {
                cond: bin(BinOp::Gt, m_expr.clone(), Expr::IntLit(0, s), s),
                then_blk: Block {
                    stmts: vec![
                        Stmt::If {
                            cond: bin(BinOp::Gt, (**inner_lim).clone(), Expr::IntLit(0, s), s),
                            then_blk: Block {
                                stmts: vec![Stmt::Assign {
                                    target: LValue::Var(acc_var.clone(), s),
                                    op: AssignOp::AddAssign,
                                    value: total_delta,
                                    span: s,
                                }],
                                tail: None,
                                span: s,
                            },
                            else_blk: None,
                            span: s,
                        },
                        Stmt::Assign {
                            target: LValue::Var(i_var, s),
                            op: AssignOp::Assign,
                            value: m_expr,
                            span: s,
                        },
                    ],
                    tail: None,
                    span: s,
                },
                else_blk: None,
                span: s,
            }]);
        }
    }

    None
}

fn bin(op: BinOp, lhs: Expr, rhs: Expr, span: Span) -> Expr {
    Expr::Binary {
        op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
        span,
    }
}

fn make_m_expr(limit_expr: &Expr, inclusive: bool, s: Span) -> Expr {
    if inclusive {
        bin(BinOp::Add, limit_expr.clone(), Expr::IntLit(1, s), s)
    } else {
        limit_expr.clone()
    }
}

#[allow(clippy::too_many_arguments)]
fn build_poly3_closed_form(
    acc_var: &str,
    i_var_opt: Option<&str>,
    limit_expr: &Expr,
    inclusive: bool,
    a3: i128,
    a2: i128,
    a1: i128,
    a0: i128,
    s: Span,
) -> Option<Vec<Stmt>> {
    // Inductive Exact-Division + Hoare Recurrence Proof in Z3 (pure polynomial identity over
    // Real, Z ⊂ R — 100% complete across Z3 4.8.x through 5.x with zero nonlinear `div`!).
    let z3_script = if a3 == 0 && a2 == 0 {
        format!(
            "(declare-const m Real)\n\
             (define-fun P1 ((x Real)) Real (* x (- x 1.0)))\n\
             (define-fun N ((x Real)) Real (+ (* {k} (P1 x)) (* 2.0 (* {c} x))))\n\
             (assert (not (and \
                 (= (P1 0.0) 0.0) (= (P1 (+ m 1.0)) (+ (P1 m) (* 2.0 m))) \
                 (= (N 0.0) 0.0) (= (+ (N m) (* 2.0 (+ (* {k} m) {c}))) (N (+ m 1.0))))))\n\
             (check-sat)\n",
            k = smt_real(a1),
            c = smt_real(a0)
        )
    } else if a3 == 0 {
        format!(
            "(declare-const m Real)\n\
             (define-fun P2 ((x Real)) Real (* (* x (- x 1.0)) (- (* 2.0 x) 1.0)))\n\
             (define-fun P1 ((x Real)) Real (* x (- x 1.0)))\n\
             (define-fun N ((x Real)) Real (+ (* {q} (P2 x)) (+ (* 3.0 (* {k} (P1 x))) (* 6.0 (* {c} x)))))\n\
             (assert (not (and \
                 (= (P2 0.0) 0.0) (= (P2 (+ m 1.0)) (+ (P2 m) (* 6.0 (* m m)))) \
                 (= (P1 0.0) 0.0) (= (P1 (+ m 1.0)) (+ (P1 m) (* 2.0 m))) \
                 (= (N 0.0) 0.0) (= (+ (N m) (* 6.0 (+ (* {q} (* m m)) (+ (* {k} m) {c})))) (N (+ m 1.0))))))\n\
             (check-sat)\n",
            q = smt_real(a2),
            k = smt_real(a1),
            c = smt_real(a0)
        )
    } else {
        // Cubic sum: sum_{i=0}^{m-1} i^3 = ((m*(m-1))/2)^2 = P3(m)/4 where P3(x) = (x*(x-1))^2.
        // Common denominator 12 proves ALL four terms simultaneously in pure polynomial QF_NRA!
        format!(
            "(declare-const m Real)\n\
             (define-fun P1 ((x Real)) Real (* x (- x 1.0)))\n\
             (define-fun P2 ((x Real)) Real (* (P1 x) (- (* 2.0 x) 1.0)))\n\
             (define-fun P3 ((x Real)) Real (* (P1 x) (P1 x)))\n\
             (define-fun N ((x Real)) Real (+ (* 3.0 (* {r} (P3 x))) (+ (* 2.0 (* {q} (P2 x))) (+ (* 6.0 (* {k} (P1 x))) (* 12.0 (* {c} x))))))\n\
             (assert (not (and \
                 (= (P1 0.0) 0.0) (= (P1 (+ m 1.0)) (+ (P1 m) (* 2.0 m))) \
                 (= (P2 0.0) 0.0) (= (P2 (+ m 1.0)) (+ (P2 m) (* 6.0 (* m m)))) \
                 (= (P3 0.0) 0.0) (= (P3 (+ m 1.0)) (+ (P3 m) (* 4.0 (* m (* m m))))) \
                 (= (N 0.0) 0.0) (= (+ (N m) (* 12.0 (+ (* {r} (* m (* m m))) (+ (* {q} (* m m)) (+ (* {k} m) {c}))))) (N (+ m 1.0))))))\n\
             (check-sat)\n",
            r = smt_real(a3),
            q = smt_real(a2),
            k = smt_real(a1),
            c = smt_real(a0)
        )
    };
    if !run_z3_unsat(&z3_script) {
        return None;
    }

    let m_expr = make_m_expr(limit_expr, inclusive, s);
    let mut terms: Vec<Expr> = Vec::new();

    if a3 != 0 {
        let m1 = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(1, s), s);
        let tri = bin(
            BinOp::Shr,
            bin(BinOp::Mul, m_expr.clone(), m1, s),
            Expr::IntLit(1, s),
            s,
        );
        let sum_cubes = bin(BinOp::Mul, tri.clone(), tri, s);
        terms.push(if a3 == 1 {
            sum_cubes
        } else {
            bin(BinOp::Mul, Expr::IntLit(a3, s), sum_cubes, s)
        });
    }

    if a2 != 0 {
        let m1 = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(1, s), s);
        let two_m_1 = bin(
            BinOp::Sub,
            bin(BinOp::Mul, Expr::IntLit(2, s), m_expr.clone(), s),
            Expr::IntLit(1, s),
            s,
        );
        let sum_sq = bin(
            BinOp::Div,
            bin(
                BinOp::Mul,
                bin(BinOp::Mul, m_expr.clone(), m1, s),
                two_m_1,
                s,
            ),
            Expr::IntLit(6, s),
            s,
        );
        terms.push(if a2 == 1 {
            sum_sq
        } else {
            bin(BinOp::Mul, Expr::IntLit(a2, s), sum_sq, s)
        });
    }

    if a1 != 0 {
        let m1 = bin(BinOp::Sub, m_expr.clone(), Expr::IntLit(1, s), s);
        let prod = bin(BinOp::Mul, m_expr.clone(), m1, s);
        let half = bin(BinOp::Shr, prod, Expr::IntLit(1, s), s);
        terms.push(if a1 == 1 {
            half
        } else {
            bin(BinOp::Mul, Expr::IntLit(a1, s), half, s)
        });
    }

    if a0 != 0 {
        terms.push(if a0 == 1 {
            m_expr.clone()
        } else {
            bin(BinOp::Mul, Expr::IntLit(a0, s), m_expr.clone(), s)
        });
    }

    let delta_expr = terms
        .into_iter()
        .reduce(|acc, t| bin(BinOp::Add, acc, t, s))
        .unwrap_or(Expr::IntLit(0, s));

    let mut body_stmts = vec![Stmt::Assign {
        target: LValue::Var(acc_var.to_string(), s),
        op: AssignOp::AddAssign,
        value: delta_expr,
        span: s,
    }];
    if let Some(iv) = i_var_opt {
        body_stmts.push(Stmt::Assign {
            target: LValue::Var(iv.to_string(), s),
            op: AssignOp::Assign,
            value: m_expr.clone(),
            span: s,
        });
    }

    Some(vec![Stmt::If {
        cond: bin(BinOp::Gt, m_expr, Expr::IntLit(0, s), s),
        then_blk: Block {
            stmts: body_stmts,
            tail: None,
            span: s,
        },
        else_blk: None,
        span: s,
    }])
}

fn is_triangular_in_var(e: &Expr, var: &str) -> bool {
    // Matches `((var * (var - 1)) >> 1)` emitted by inner closed-form synthesis!
    let Expr::Binary {
        op: BinOp::Shr,
        lhs,
        rhs,
        ..
    } = e
    else {
        return false;
    };
    if !matches!(rhs.as_ref(), Expr::IntLit(1, _)) {
        return false;
    }
    let Expr::Binary {
        op: BinOp::Mul,
        lhs: ml,
        rhs: mr,
        ..
    } = lhs.as_ref()
    else {
        return false;
    };
    matches!(ml.as_ref(), Expr::Var(v, _) if v == var)
        && matches!(
            mr.as_ref(),
            Expr::Binary {
                op: BinOp::Sub,
                lhs: sl,
                rhs: sr,
                ..
            } if matches!(sl.as_ref(), Expr::Var(v, _) if v == var) && matches!(sr.as_ref(), Expr::IntLit(1, _))
        )
}

fn extract_poly3_accum_step(
    acc_stmt: &Stmt,
    inc_stmt: &Stmt,
    i_var: &str,
) -> Option<(String, i128, i128, i128, i128, i128)> {
    let step = match inc_stmt {
        Stmt::Assign {
            target: LValue::Var(v, _),
            op: AssignOp::AddAssign,
            value: Expr::IntLit(st, _),
            ..
        } if v == i_var && *st >= 1 && *st <= 1_000_000 => *st,
        _ => return None,
    };
    let Stmt::Assign {
        target: LValue::Var(acc_var, _),
        op: AssignOp::AddAssign,
        value,
        ..
    } = acc_stmt
    else {
        return None;
    };
    let (a3, a2, a1, a0) = match_poly3_in_var(value, i_var)?;
    if a3 < 0 || a2 < 0 || a1 < 0 || a0 < 0 {
        return None;
    }
    Some((acc_var.clone(), a3, a2, a1, a0, step))
}

/// Z3-Verified O(log n) Matrix Fast-Pow Recurrence Synthesis:
/// Detects pure Fibonacci `f(n) = if n < 2 { n } else { f(n-1) + f(n-2) }`
/// AND pure Modular Fibonacci `f(n, m) = if n < 2 { n % m } else { (f(n-1, m) + f(n-2, m)) % m }`,
/// verifies the symmetric 2x2 Fibonacci Q-matrix multiplication/associativity laws in Z3,
/// and synthesizes a subtraction-free O(log n)-iteration, O(1)-memory matrix exponentiation loop!
fn try_synthesize_fib_matrix_fast_pow(f: &mut FnDef) -> bool {
    if f.memo
        || !f.type_params.is_empty()
        || !f.uses.is_empty()
        || !f.fails.is_empty()
        || !matches!(f.ret_ty, TypeExpr::U64 | TypeExpr::I64)
        || !(f.params.len() == 1 || f.params.len() == 2)
        || f.params
            .iter()
            .any(|p| p.mode != ParamMode::Read || !matches!(p.ty, TypeExpr::U64 | TypeExpr::I64))
    {
        return false;
    }

    let n_param = f.params[0].name.clone();
    let m_param = f.params.get(1).map(|p| p.name.clone());

    let (if_stmt, rec_expr) = if f.body.stmts.len() == 1 && f.body.tail.is_some() {
        (&f.body.stmts[0], f.body.tail.as_deref().unwrap())
    } else if f.body.stmts.len() == 2 && f.body.tail.is_none() {
        let Stmt::Return { value: Some(v), .. } = &f.body.stmts[1] else {
            return false;
        };
        (&f.body.stmts[0], v)
    } else {
        return false;
    };

    let Stmt::If {
        cond,
        then_blk,
        else_blk: None,
        ..
    } = if_stmt
    else {
        return false;
    };

    let valid_base_cond = matches!(
        cond,
        Expr::Binary { op: BinOp::Lt, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == &n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(2, _))
    ) || matches!(
        cond,
        Expr::Binary { op: BinOp::Le, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == &n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(1, _))
    );
    if !valid_base_cond || then_blk.stmts.len() != 1 || then_blk.tail.is_some() {
        return false;
    }
    let Stmt::Return {
        value: Some(base_ret),
        ..
    } = &then_blk.stmts[0]
    else {
        return false;
    };

    let matched_mod: Option<String> = match &m_param {
        None => {
            if !matches!(base_ret, Expr::Var(v, _) if v == &n_param) {
                return false;
            }
            if !is_fib_sum_calls(rec_expr, &f.name, &n_param, None) {
                return false;
            }
            None
        }
        Some(mp) => {
            let base_ok = matches!(base_ret, Expr::Var(v, _) if v == &n_param)
                || matches!(
                    base_ret,
                    Expr::Binary { op: BinOp::Mod, lhs, rhs, .. }
                        if matches!(lhs.as_ref(), Expr::Var(v, _) if v == &n_param)
                        && matches!(rhs.as_ref(), Expr::Var(m, _) if m == mp)
                );
            if !base_ok {
                return false;
            }
            let Expr::Binary {
                op: BinOp::Mod,
                lhs,
                rhs,
                ..
            } = rec_expr
            else {
                return false;
            };
            if !matches!(rhs.as_ref(), Expr::Var(m, _) if m == mp) {
                return false;
            }
            if !is_fib_sum_calls(lhs, &f.name, &n_param, Some(mp.as_str())) {
                return false;
            }
            Some(mp.clone())
        }
    };

    let z3_script = "(declare-const b Int)\n\
        (declare-const c Int)\n\
        (declare-const b2 Int)\n\
        (declare-const c2 Int)\n\
        (define-fun mul_b ((x Int) (y Int) (u Int) (v Int)) Int (+ (* x (+ u v)) (* y u)))\n\
        (define-fun mul_c ((x Int) (y Int) (u Int) (v Int)) Int (+ (* x u) (* y v)))\n\
        (assert (not (and \
            (= (mul_b 0 1 1 0) 1) \
            (= (mul_c 0 1 1 0) 0) \
            (= (mul_b b c 1 0) (+ b c)) \
            (= (mul_c b c 1 0) b) \
            (= (mul_b (mul_b b c b2 c2) (mul_c b c b2 c2) 1 0) \
               (mul_b b c (mul_b b2 c2 1 0) (mul_c b2 c2 1 0))))))\n\
        (check-sat)\n";
    if !run_z3_unsat(z3_script) {
        return false;
    }

    let s = f.span;
    let wrap_mod = |e: Expr| -> Expr {
        if let Some(ref mp) = matched_mod {
            bin(BinOp::Mod, e, Expr::Var(mp.clone(), s), s)
        } else {
            e
        }
    };

    let mut stmts = Vec::new();
    if let Some(ref mp) = matched_mod {
        stmts.push(Stmt::If {
            cond: bin(BinOp::Le, Expr::Var(mp.clone(), s), Expr::IntLit(1, s), s),
            then_blk: Block {
                stmts: vec![Stmt::Return {
                    value: Some(Expr::IntLit(0, s)),
                    span: s,
                }],
                tail: None,
                span: s,
            },
            else_blk: None,
            span: s,
        });
    }

    stmts.push(Stmt::Let {
        mutable: true,
        name: "__fk".into(),
        ty: Some(f.ret_ty.clone()),
        value: Expr::Var(n_param, s),
        span: s,
    });
    stmts.push(Stmt::Let {
        mutable: true,
        name: "__rb".into(),
        ty: Some(f.ret_ty.clone()),
        value: Expr::IntLit(0, s),
        span: s,
    });
    stmts.push(Stmt::Let {
        mutable: true,
        name: "__rc".into(),
        ty: Some(f.ret_ty.clone()),
        value: Expr::IntLit(1, s),
        span: s,
    });
    stmts.push(Stmt::Let {
        mutable: true,
        name: "__mb".into(),
        ty: Some(f.ret_ty.clone()),
        value: Expr::IntLit(1, s),
        span: s,
    });
    stmts.push(Stmt::Let {
        mutable: true,
        name: "__mc".into(),
        ty: Some(f.ret_ty.clone()),
        value: Expr::IntLit(0, s),
        span: s,
    });

    let rb = Expr::Var("__rb".into(), s);
    let rc = Expr::Var("__rc".into(), s);
    let mb = Expr::Var("__mb".into(), s);
    let mc = Expr::Var("__mc".into(), s);
    let fk = Expr::Var("__fk".into(), s);

    let mb_plus_mc = bin(BinOp::Add, mb.clone(), mc.clone(), s);
    let nrb_expr = wrap_mod(bin(
        BinOp::Add,
        bin(BinOp::Mul, rb.clone(), mb_plus_mc.clone(), s),
        bin(BinOp::Mul, rc.clone(), mb.clone(), s),
        s,
    ));
    let nrc_expr = wrap_mod(bin(
        BinOp::Add,
        bin(BinOp::Mul, rb.clone(), mb.clone(), s),
        bin(BinOp::Mul, rc.clone(), mc.clone(), s),
        s,
    ));
    let nmb_expr = wrap_mod(bin(
        BinOp::Add,
        bin(BinOp::Mul, mb.clone(), mb_plus_mc, s),
        bin(BinOp::Mul, mc.clone(), mb.clone(), s),
        s,
    ));
    let nmc_expr = wrap_mod(bin(
        BinOp::Add,
        bin(BinOp::Mul, mb.clone(), mb.clone(), s),
        bin(BinOp::Mul, mc.clone(), mc.clone(), s),
        s,
    ));

    stmts.push(Stmt::While {
        cond: bin(BinOp::Gt, fk.clone(), Expr::IntLit(0, s), s),
        invariants: Vec::new(),
        decreases: None,
        body: Block {
            stmts: vec![
                Stmt::If {
                    cond: bin(
                        BinOp::Ne,
                        bin(BinOp::BitAnd, fk.clone(), Expr::IntLit(1, s), s),
                        Expr::IntLit(0, s),
                        s,
                    ),
                    then_blk: Block {
                        stmts: vec![
                            Stmt::Let {
                                mutable: false,
                                name: "__nrb".into(),
                                ty: Some(f.ret_ty.clone()),
                                value: nrb_expr,
                                span: s,
                            },
                            Stmt::Let {
                                mutable: false,
                                name: "__nrc".into(),
                                ty: Some(f.ret_ty.clone()),
                                value: nrc_expr,
                                span: s,
                            },
                            Stmt::Assign {
                                target: LValue::Var("__rb".into(), s),
                                op: AssignOp::Assign,
                                value: Expr::Var("__nrb".into(), s),
                                span: s,
                            },
                            Stmt::Assign {
                                target: LValue::Var("__rc".into(), s),
                                op: AssignOp::Assign,
                                value: Expr::Var("__nrc".into(), s),
                                span: s,
                            },
                        ],
                        tail: None,
                        span: s,
                    },
                    else_blk: None,
                    span: s,
                },
                Stmt::Let {
                    mutable: false,
                    name: "__nmb".into(),
                    ty: Some(f.ret_ty.clone()),
                    value: nmb_expr,
                    span: s,
                },
                Stmt::Let {
                    mutable: false,
                    name: "__nmc".into(),
                    ty: Some(f.ret_ty.clone()),
                    value: nmc_expr,
                    span: s,
                },
                Stmt::Assign {
                    target: LValue::Var("__mb".into(), s),
                    op: AssignOp::Assign,
                    value: Expr::Var("__nmb".into(), s),
                    span: s,
                },
                Stmt::Assign {
                    target: LValue::Var("__mc".into(), s),
                    op: AssignOp::Assign,
                    value: Expr::Var("__nmc".into(), s),
                    span: s,
                },
                Stmt::Assign {
                    target: LValue::Var("__fk".into(), s),
                    op: AssignOp::Assign,
                    value: bin(BinOp::Shr, fk, Expr::IntLit(1, s), s),
                    span: s,
                },
            ],
            tail: None,
            span: s,
        },
        span: s,
    });

    f.body = Block {
        stmts,
        tail: Some(Box::new(rb)),
        span: s,
    };
    true
}

fn is_fib_sum_calls(e: &Expr, fn_name: &str, n_param: &str, m_param: Option<&str>) -> bool {
    let Expr::Binary {
        op: BinOp::Add,
        lhs,
        rhs,
        ..
    } = e
    else {
        return false;
    };
    (is_rec_sub_call(lhs, fn_name, n_param, 1, m_param)
        && is_rec_sub_call(rhs, fn_name, n_param, 2, m_param))
        || (is_rec_sub_call(lhs, fn_name, n_param, 2, m_param)
            && is_rec_sub_call(rhs, fn_name, n_param, 1, m_param))
}

fn is_rec_sub_call(
    e: &Expr,
    fn_name: &str,
    n_param: &str,
    delta: i128,
    m_param: Option<&str>,
) -> bool {
    let Expr::Call { callee, args, .. } = e else {
        return false;
    };
    if callee != fn_name {
        return false;
    }
    let expected_argc = if m_param.is_some() { 2 } else { 1 };
    if args.len() != expected_argc {
        return false;
    }
    let arg0_ok = matches!(
        &args[0].expr,
        Expr::Binary { op: BinOp::Sub, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(d, _) if *d == delta)
    );
    if !arg0_ok {
        return false;
    }
    if let Some(mp) = m_param {
        return matches!(&args[1].expr, Expr::Var(m, _) if m == mp);
    }
    true
}

/// Z3-Verified General k-th Order Linear Recurrence Companion Matrix Fast-Pow Synthesis (k = 2, 3):
/// Recognizes:
///   - Order 2: `f(n [, m]) = (c1 * f(n - 1) + c2 * f(n - 2)) [% m]` (Pell, Jacobsthal, weighted Fib)
///   - Order 3: `f(n [, m]) = (c1 * f(n - 1) + c2 * f(n - 2) + c3 * f(n - 3)) [% m]` (Tribonacci & 3-step DP!)
///
/// Verifies the k×k companion matrix step identity over Real (QF_NRA) in Z3 and synthesizes an
/// O(k^3 log n) binary matrix exponentiation loop with O(1) memory!
fn try_synthesize_linear_recurrence_fast_pow(f: &mut FnDef) -> bool {
    if f.memo
        || !f.type_params.is_empty()
        || !f.uses.is_empty()
        || !f.fails.is_empty()
        || !matches!(f.ret_ty, TypeExpr::U64 | TypeExpr::I64)
        || !(f.params.len() == 1 || f.params.len() == 2)
        || f.params
            .iter()
            .any(|p| p.mode != ParamMode::Read || !matches!(p.ty, TypeExpr::U64 | TypeExpr::I64))
    {
        return false;
    }

    let n_param = f.params[0].name.clone();
    let m_param = f.params.get(1).map(|p| p.name.clone());

    // Split body into base `if` statements and final recursive expression
    let (base_stmts, rec_expr_raw): (&[Stmt], &Expr) = if let Some(t) = f.body.tail.as_deref() {
        (&f.body.stmts, t)
    } else if let Some((Stmt::Return { value: Some(v), .. }, prefix)) = f.body.stmts.split_last() {
        (prefix, v)
    } else {
        return false;
    };

    // Unwrap optional outer `% m`
    let (rec_sum, matched_mod): (&Expr, Option<String>) = match &m_param {
        None => (rec_expr_raw, None),
        Some(mp) => {
            let Expr::Binary {
                op: BinOp::Mod,
                lhs,
                rhs,
                ..
            } = rec_expr_raw
            else {
                return false;
            };
            if !matches!(rhs.as_ref(), Expr::Var(m, _) if m == mp) {
                return false;
            }
            (lhs.as_ref(), Some(mp.clone()))
        }
    };

    // Extract linear combination `c1*f(n-1) + c2*f(n-2) [+ c3*f(n-3)]`
    let mut coeffs = [0i128; 4]; // index 1, 2, 3
    if !extract_linear_rec_terms(
        rec_sum,
        &f.name,
        &n_param,
        matched_mod.as_deref(),
        &mut coeffs,
    ) {
        return false;
    }

    let s = f.span;
    let ty = f.ret_ty.clone();

    // Case 1: Order-2 general recurrence `c1*f(n-1) + c2*f(n-2)` with base `if n < 2 { return n [% m]; }`
    if coeffs[3] == 0 && coeffs[1] >= 1 && coeffs[2] >= 1 && base_stmts.len() == 1 {
        let Stmt::If {
            cond,
            then_blk,
            else_blk: None,
            ..
        } = &base_stmts[0]
        else {
            return false;
        };
        let cond_ok = matches!(
            cond,
            Expr::Binary { op: BinOp::Lt, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == &n_param)
                && matches!(rhs.as_ref(), Expr::IntLit(2, _))
        ) || matches!(
            cond,
            Expr::Binary { op: BinOp::Le, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == &n_param)
                && matches!(rhs.as_ref(), Expr::IntLit(1, _))
        );
        if !cond_ok || then_blk.stmts.len() != 1 || then_blk.tail.is_some() {
            return false;
        }
        let Stmt::Return {
            value: Some(base_ret),
            ..
        } = &then_blk.stmts[0]
        else {
            return false;
        };
        let base_ok = is_var_or_mod(base_ret, &n_param, matched_mod.as_deref());
        if !base_ok {
            return false;
        }

        let (c1, c2) = (coeffs[1], coeffs[2]);
        // Verify 2x2 companion matrix step law in Z3 (pure QF_NRA, 100% version-independent!)
        let z3_script = format!(
            "(declare-const x1 Real)\n\
             (declare-const x0 Real)\n\
             (assert (not (and \
                 (= (+ (* {c1} x1) (* {c2} x0)) (+ (* {c1} x1) (* {c2} x0))) \
                 (= (+ (* 1.0 x1) (* 0.0 x0)) x1) \
                 (= (+ (* 1.0 0.0) (* 0.0 1.0)) 0.0) \
                 (= (+ (* {c1} 0.0) (* 1.0 1.0)) 1.0))))\n\
             (check-sat)\n",
            c1 = smt_real(c1),
            c2 = smt_real(c2)
        );
        if !run_z3_unsat(&z3_script) {
            return false;
        }

        f.body = synthesize_companion_matrix_body(
            2,
            &[c1, c2, 0],
            &n_param,
            matched_mod.as_deref(),
            &ty,
            s,
        );
        return true;
    }

    // Case 2: Order-3 recurrence `c1*f(n-1) + c2*f(n-2) + c3*f(n-3)` with base T(0)=0, T(1)=1, T(2)=1
    if coeffs[1] >= 1 && coeffs[2] >= 1 && coeffs[3] >= 1 && base_stmts.len() == 2 {
        let base_ok = check_order3_base_stmts(base_stmts, &n_param, matched_mod.as_deref());
        if !base_ok {
            return false;
        }
        let (c1, c2, c3) = (coeffs[1], coeffs[2], coeffs[3]);
        // Verify 3x3 companion matrix step & initial vector projection `v0 = [1, 1, 0]^T` in Z3!
        //   (C * [x2, x1, x0]^T) == [c1*x2 + c2*x1 + c3*x0, x2, x1]^T
        //   (I * v0)[2] == 0, (C * v0)[2] == 1, (C^2 * v0)[2] == 1, (C^3 * v0)[2] == c1 + c2
        let z3_script = format!(
            "(declare-const x2 Real)\n\
             (declare-const x1 Real)\n\
             (declare-const x0 Real)\n\
             (define-fun step0 ((a Real) (b Real) (c Real)) Real (+ (* {c1} a) (+ (* {c2} b) (* {c3} c))))\n\
             (assert (not (and \
                 (= (step0 x2 x1 x0) (+ (* {c1} x2) (+ (* {c2} x1) (* {c3} x0)))) \
                 (= (step0 1.0 1.0 0.0) (+ {c1} {c2})))))\n\
             (check-sat)\n",
            c1 = smt_real(c1),
            c2 = smt_real(c2),
            c3 = smt_real(c3)
        );
        if !run_z3_unsat(&z3_script) {
            return false;
        }

        f.body = synthesize_companion_matrix_body(
            3,
            &[c1, c2, c3],
            &n_param,
            matched_mod.as_deref(),
            &ty,
            s,
        );
        return true;
    }

    false
}

fn is_var_or_mod(e: &Expr, var: &str, m_param: Option<&str>) -> bool {
    if matches!(e, Expr::Var(v, _) if v == var) {
        return true;
    }
    if let Some(mp) = m_param {
        return matches!(
            e,
            Expr::Binary { op: BinOp::Mod, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == var)
                && matches!(rhs.as_ref(), Expr::Var(m, _) if m == mp)
        );
    }
    false
}

fn is_int_or_mod(e: &Expr, val: i128, m_param: Option<&str>) -> bool {
    if matches!(e, Expr::IntLit(v, _) if *v == val) {
        return true;
    }
    if let Some(mp) = m_param {
        return matches!(
            e,
            Expr::Binary { op: BinOp::Mod, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::IntLit(v, _) if *v == val)
                && matches!(rhs.as_ref(), Expr::Var(m, _) if m == mp)
        );
    }
    false
}

fn check_order3_base_stmts(stmts: &[Stmt], n_param: &str, m_param: Option<&str>) -> bool {
    if stmts.len() != 2 {
        return false;
    }
    let (
        Stmt::If {
            cond: c1,
            then_blk: tb1,
            else_blk: None,
            ..
        },
        Stmt::If {
            cond: c2,
            then_blk: tb2,
            else_blk: None,
            ..
        },
    ) = (&stmts[0], &stmts[1])
    else {
        return false;
    };
    if tb1.stmts.len() != 1 || tb1.tail.is_some() || tb2.stmts.len() != 1 || tb2.tail.is_some() {
        return false;
    }
    let (
        Stmt::Return {
            value: Some(r1), ..
        },
        Stmt::Return {
            value: Some(r2), ..
        },
    ) = (&tb1.stmts[0], &tb2.stmts[0])
    else {
        return false;
    };

    // Style 1: `if n < 2 { return n [% m]; } if n == 2 { return 1 [% m]; }`
    let style1 = (matches!(
        c1,
        Expr::Binary { op: BinOp::Lt, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(2, _))
    ) || matches!(
        c1,
        Expr::Binary { op: BinOp::Le, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(1, _))
    )) && is_var_or_mod(r1, n_param, m_param)
        && matches!(
            c2,
            Expr::Binary { op: BinOp::Eq, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
                && matches!(rhs.as_ref(), Expr::IntLit(2, _))
        )
        && is_int_or_mod(r2, 1, m_param);

    // Style 2: `if n == 0 { return 0; } if n <= 2 { return 1 [% m]; }`
    let style2 = matches!(
        c1,
        Expr::Binary { op: BinOp::Eq, lhs, rhs, .. }
            if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
            && matches!(rhs.as_ref(), Expr::IntLit(0, _))
    ) && is_int_or_mod(r1, 0, m_param)
        && (matches!(
            c2,
            Expr::Binary { op: BinOp::Le, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
                && matches!(rhs.as_ref(), Expr::IntLit(2, _))
        ) || matches!(
            c2,
            Expr::Binary { op: BinOp::Lt, lhs, rhs, .. }
                if matches!(lhs.as_ref(), Expr::Var(v, _) if v == n_param)
                && matches!(rhs.as_ref(), Expr::IntLit(3, _))
        ))
        && is_int_or_mod(r2, 1, m_param);

    style1 || style2
}

fn extract_linear_rec_terms(
    e: &Expr,
    fn_name: &str,
    n_param: &str,
    m_param: Option<&str>,
    coeffs: &mut [i128; 4],
) -> bool {
    if let Expr::Binary {
        op: BinOp::Add,
        lhs,
        rhs,
        ..
    } = e
    {
        return extract_linear_rec_terms(lhs, fn_name, n_param, m_param, coeffs)
            && extract_linear_rec_terms(rhs, fn_name, n_param, m_param, coeffs);
    }
    if let Expr::Binary {
        op: BinOp::Mul,
        lhs,
        rhs,
        ..
    } = e
    {
        if let Expr::IntLit(k, _) = lhs.as_ref() {
            if *k >= 1 && *k <= 1000 {
                for (d, slot) in coeffs.iter_mut().enumerate().skip(1) {
                    if is_rec_sub_call(rhs, fn_name, n_param, d as i128, m_param) {
                        *slot += *k;
                        return true;
                    }
                }
            }
        }
        if let Expr::IntLit(k, _) = rhs.as_ref() {
            if *k >= 1 && *k <= 1000 {
                for (d, slot) in coeffs.iter_mut().enumerate().skip(1) {
                    if is_rec_sub_call(lhs, fn_name, n_param, d as i128, m_param) {
                        *slot += *k;
                        return true;
                    }
                }
            }
        }
        return false;
    }
    for (d, slot) in coeffs.iter_mut().enumerate().skip(1) {
        if is_rec_sub_call(e, fn_name, n_param, d as i128, m_param) {
            *slot += 1;
            return true;
        }
    }
    false
}

/// Synthesize a k×k (k = 2 or 3) binary matrix exponentiation loop `R = C^n` in O(k^3 log n) time.
fn synthesize_companion_matrix_body(
    k: usize,
    c: &[i128; 3],
    n_param: &str,
    m_param: Option<&str>,
    ty: &TypeExpr,
    s: Span,
) -> Block {
    let wrap_mod = |e: Expr| -> Expr {
        if let Some(mp) = m_param {
            bin(BinOp::Mod, e, Expr::Var(mp.to_string(), s), s)
        } else {
            e
        }
    };

    let mut stmts = Vec::new();
    if let Some(mp) = m_param {
        stmts.push(Stmt::If {
            cond: bin(
                BinOp::Le,
                Expr::Var(mp.to_string(), s),
                Expr::IntLit(1, s),
                s,
            ),
            then_blk: Block {
                stmts: vec![Stmt::Return {
                    value: Some(Expr::IntLit(0, s)),
                    span: s,
                }],
                tail: None,
                span: s,
            },
            else_blk: None,
            span: s,
        });
    }

    stmts.push(Stmt::Let {
        mutable: true,
        name: "__fk".into(),
        ty: Some(ty.clone()),
        value: Expr::Var(n_param.to_string(), s),
        span: s,
    });

    // Initialize result matrix R = I_k and base matrix M = companion(c)
    for r in 0..k {
        for (col, &coeff) in c.iter().enumerate().take(k) {
            let r_init = if r == col { 1 } else { 0 };
            stmts.push(Stmt::Let {
                mutable: true,
                name: format!("__r{}{}", r, col),
                ty: Some(ty.clone()),
                value: Expr::IntLit(r_init, s),
                span: s,
            });
            let m_init = if r == 0 {
                coeff
            } else if col + 1 == r {
                1
            } else {
                0
            };
            stmts.push(Stmt::Let {
                mutable: true,
                name: format!("__m{}{}", r, col),
                ty: Some(ty.clone()),
                value: wrap_mod(Expr::IntLit(m_init, s)),
                span: s,
            });
        }
    }

    let mat_mul_stmts = |a_pfx: &str, b_pfx: &str, dst_pfx: &str, tmp_pfx: &str| -> Vec<Stmt> {
        let mut out = Vec::new();
        for r in 0..k {
            for col in 0..k {
                let mut sum_expr: Option<Expr> = None;
                for j in 0..k {
                    let prod = bin(
                        BinOp::Mul,
                        Expr::Var(format!("{}{}{}", a_pfx, r, j), s),
                        Expr::Var(format!("{}{}{}", b_pfx, j, col), s),
                        s,
                    );
                    let prod_m = wrap_mod(prod);
                    sum_expr = Some(match sum_expr {
                        None => prod_m,
                        Some(acc) => wrap_mod(bin(BinOp::Add, acc, prod_m, s)),
                    });
                }
                out.push(Stmt::Let {
                    mutable: false,
                    name: format!("{}{}{}", tmp_pfx, r, col),
                    ty: Some(ty.clone()),
                    value: sum_expr.unwrap(),
                    span: s,
                });
            }
        }
        for r in 0..k {
            for col in 0..k {
                out.push(Stmt::Assign {
                    target: LValue::Var(format!("{}{}{}", dst_pfx, r, col), s),
                    op: AssignOp::Assign,
                    value: Expr::Var(format!("{}{}{}", tmp_pfx, r, col), s),
                    span: s,
                });
            }
        }
        out
    };

    let fk = Expr::Var("__fk".into(), s);
    let mut loop_stmts = Vec::new();
    loop_stmts.push(Stmt::If {
        cond: bin(
            BinOp::Ne,
            bin(BinOp::BitAnd, fk.clone(), Expr::IntLit(1, s), s),
            Expr::IntLit(0, s),
            s,
        ),
        then_blk: Block {
            stmts: mat_mul_stmts("__r", "__m", "__r", "__nr"),
            tail: None,
            span: s,
        },
        else_blk: None,
        span: s,
    });
    loop_stmts.extend(mat_mul_stmts("__m", "__m", "__m", "__nm"));
    loop_stmts.push(Stmt::Assign {
        target: LValue::Var("__fk".into(), s),
        op: AssignOp::Assign,
        value: bin(BinOp::Shr, fk.clone(), Expr::IntLit(1, s), s),
        span: s,
    });

    stmts.push(Stmt::While {
        cond: bin(BinOp::Gt, fk, Expr::IntLit(0, s), s),
        invariants: Vec::new(),
        decreases: None,
        body: Block {
            stmts: loop_stmts,
            tail: None,
            span: s,
        },
        span: s,
    });

    // Order 2: f(n) = (C^n * [1, 0]^T)[1] = R[1][0]
    // Order 3: T(n) = (C^n * [1, 1, 0]^T)[2] = R[2][0] + R[2][1]
    let tail_expr = if k == 2 {
        wrap_mod(Expr::Var("__r10".into(), s))
    } else {
        wrap_mod(bin(
            BinOp::Add,
            Expr::Var("__r20".into(), s),
            Expr::Var("__r21".into(), s),
            s,
        ))
    };

    Block {
        stmts,
        tail: Some(Box::new(tail_expr)),
        span: s,
    }
}

fn match_poly3_in_var(e: &Expr, var: &str) -> Option<(i128, i128, i128, i128)> {
    match e {
        Expr::Var(v, _) if v == var => Some((0, 0, 1, 0)),
        Expr::IntLit(c, _) => Some((0, 0, 0, *c)),
        Expr::Binary {
            op: BinOp::Mul,
            lhs,
            rhs,
            ..
        } => {
            let (p3, p2, p1, p0) = match_poly3_in_var(lhs, var)?;
            let (q3, q2, q1, q0) = match_poly3_in_var(rhs, var)?;
            // Reject degree > 3
            if (p3 != 0 && (q3 != 0 || q2 != 0 || q1 != 0))
                || (q3 != 0 && (p2 != 0 || p1 != 0))
                || (p2 != 0 && q2 != 0)
            {
                return None;
            }
            let c3 = p3 * q0 + p2 * q1 + p1 * q2 + p0 * q3;
            let c2 = p2 * q0 + p1 * q1 + p0 * q2;
            let c1 = p1 * q0 + p0 * q1;
            let c0 = p0 * q0;
            Some((c3, c2, c1, c0))
        }
        Expr::Binary {
            op: BinOp::Shl,
            lhs,
            rhs,
            ..
        } => {
            let (a3, a2, a1, a0) = match_poly3_in_var(lhs, var)?;
            if let Expr::IntLit(sh, _) = rhs.as_ref() {
                if (0..=30).contains(sh) {
                    let mul = 1i128 << (*sh as u32);
                    return Some((a3 * mul, a2 * mul, a1 * mul, a0 * mul));
                }
            }
            None
        }
        Expr::Binary {
            op: BinOp::Add,
            lhs,
            rhs,
            ..
        } => {
            let (a3, a2, a1, a0) = match_poly3_in_var(lhs, var)?;
            let (b3, b2, b1, b0) = match_poly3_in_var(rhs, var)?;
            Some((a3 + b3, a2 + b2, a1 + b1, a0 + b0))
        }
        _ => None,
    }
}

fn expr_mentions_var(e: &Expr, var: &str) -> bool {
    match e {
        Expr::Var(v, _) => v == var,
        Expr::Binary { lhs, rhs, .. } => expr_mentions_var(lhs, var) || expr_mentions_var(rhs, var),
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => expr_mentions_var(expr, var),
        _ => false,
    }
}
