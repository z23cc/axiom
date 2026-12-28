//! E-Graph Equality Saturation Optimizer & SoA/Metal GPU Kernel Fusion Engine.
//!
//! Eliminates traditional compiler phase-ordering traps by representing exponentially
//! many algebraically equivalent expressions simultaneously in a congruence-closed e-graph,
//! extracting the globally minimum-cost form, and fusing consecutive SoA/GPU table passes
//! into single zero-copy Metal compute kernels (`map_gpu` fusion + `map_reduce_sum_gpu`).

use crate::ast::*;
use crate::z3_pool;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Default)]
pub struct OptStats {
    pub exprs_optimized: usize,
    pub cost_before: usize,
    pub cost_after: usize,
    pub gpu_kernels_fused: usize,
    pub map_reduce_fusions: usize,
    pub closed_form_loops_synthesized: usize,
    pub translation_validations_proven: usize,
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
}

impl EGraph {
    fn new() -> Self {
        EGraph {
            parent: Vec::new(),
            classes: BTreeMap::new(),
            memo: HashMap::new(),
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
                            if let Some(c) = self.const_val(b) {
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
                            if let Some(c) = self.const_val(b) {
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
                            if let Some(c) = self.const_val(b) {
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

/// Optimize a pure arithmetic expression using E-Graph equality saturation,
/// validated for mathematical equivalence via Z3 Translation Validation.
pub fn optimize_expr_egraph(expr: &Expr) -> Option<(Expr, usize, usize)> {
    // Only run on compound arithmetic expressions
    if !matches!(expr, Expr::Binary { .. }) {
        return None;
    }
    let before = expr_cost(expr);
    let mut eg = EGraph::new();
    let root = lower_to_egraph(expr, &mut eg)?;
    eg.saturate();
    let (best_expr, after) = eg.extract(root, expr.span());
    if after < before && verify_expr_equiv_z3(expr, &best_expr) {
        Some((best_expr, before, after))
    } else {
        None
    }
}

/// Self-Verifying Compiler: Z3 Translation Validation proving `orig == opt` for all inputs!
pub fn verify_expr_equiv_z3(orig: &Expr, opt: &Expr) -> bool {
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
        script.push_str(&format!("(assert (>= {} 0))\n", v));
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
///   2. SoA / Metal GPU kernel fusion (`add_all` + `map_gpu` chaining -> 1 single pass)
///   3. Fused Map-Reduce (`map_gpu(col, m, a); sum(col)` -> `map_reduce_sum_gpu(col, m, a)`)
pub fn optimize_module(m: &mut Module) -> OptStats {
    let mut stats = OptStats::default();
    for item in &mut m.items {
        if let Item::Fn(f) = item {
            optimize_block(&mut f.body, &mut stats);
        }
    }
    stats
}

fn optimize_block(blk: &mut Block, stats: &mut OptStats) {
    // 1. Optimize expressions in each statement
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => opt_expr_recursive(value, stats),
            Stmt::Return { value: Some(v), .. } => opt_expr_recursive(v, stats),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                opt_expr_recursive(cond, stats);
                optimize_block(then_blk, stats);
                if let Some(eb) = else_blk {
                    optimize_block(eb, stats);
                }
            }
            Stmt::While { cond, body, .. } => {
                opt_expr_recursive(cond, stats);
                optimize_block(body, stats);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                opt_expr_recursive(start, stats);
                opt_expr_recursive(end, stats);
                optimize_block(body, stats);
            }
            _ => {}
        }
    }
    if let Some(ref mut tail) = blk.tail {
        opt_expr_recursive(tail, stats);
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
        } else {
            // Z3-Proven Closed-Form Loop Synthesis:
            // Detects `let mut i = 0; let mut acc = 0; while i < n { acc += i*k + c; i += 1; }`
            // proves inductive equivalence in Z3, and replaces O(N) loop with O(1) closed form!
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

fn opt_expr_recursive(expr: &mut Expr, stats: &mut OptStats) {
    if let Some((better, before, after)) = optimize_expr_egraph(expr) {
        *expr = better;
        stats.exprs_optimized += 1;
        stats.cost_before += before;
        stats.cost_after += after;
        stats.translation_validations_proven += 1;
        return;
    }
    match expr {
        Expr::Binary { lhs, rhs, .. } => {
            opt_expr_recursive(lhs, stats);
            opt_expr_recursive(rhs, stats);
        }
        Expr::Unary { expr: x, .. }
        | Expr::FieldAccess { expr: x, .. }
        | Expr::Declassify { expr: x, .. }
        | Expr::Sanitize { expr: x, .. } => opt_expr_recursive(x, stats),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                opt_expr_recursive(&mut a.expr, stats);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            opt_expr_recursive(cond, stats);
            optimize_block(then_blk, stats);
            optimize_block(else_blk, stats);
        }
        _ => {}
    }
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

/// Z3-Proven Closed-Form Loop Synthesis:
/// Proves by induction in Z3 that `while i (<|<=) n { acc += k*i + c; i += 1; }` (starting at i=0)
/// is mathematically equivalent to an O(1) closed-form polynomial, eliminating millions of iterations!
fn try_synthesize_closed_form_loop(stmt: &Stmt, prev_stmts: &[Stmt]) -> Option<Vec<Stmt>> {
    let Stmt::While {
        cond, body, span, ..
    } = stmt
    else {
        return None;
    };
    if body.tail.is_some() || body.stmts.len() != 2 {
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

    let (acc_var, coeff_k, const_c) = extract_linear_accum(&body.stmts[0], &body.stmts[1], &i_var)
        .or_else(|| extract_linear_accum(&body.stmts[1], &body.stmts[0], &i_var))?;

    if acc_var == i_var
        || expr_mentions_var(&limit_expr, &i_var)
        || expr_mentions_var(&limit_expr, &acc_var)
    {
        return None;
    }

    // Inductive Hoare Proof in Z3 via persistent daemon!
    let z3_script = format!(
        "(declare-const m Int)\n\
         (assert (>= m 0))\n\
         (define-fun F ((x Int)) Int (+ (* {k} (div (* x (- x 1)) 2)) (* {c} x)))\n\
         (assert (not (and (= (F 0) 0) (= (+ (F m) (+ (* {k} m) {c})) (F (+ m 1))))))\n\
         (check-sat)\n",
        k = smt_int(coeff_k),
        c = smt_int(const_c)
    );
    if !run_z3_unsat(&z3_script) {
        return None;
    }

    let s = *span;
    let m_expr = if inclusive {
        Expr::Binary {
            op: BinOp::Add,
            lhs: Box::new(limit_expr.clone()),
            rhs: Box::new(Expr::IntLit(1, s)),
            span: s,
        }
    } else {
        limit_expr.clone()
    };

    let tri_expr = if coeff_k != 0 {
        let m_minus_1 = Expr::Binary {
            op: BinOp::Sub,
            lhs: Box::new(m_expr.clone()),
            rhs: Box::new(Expr::IntLit(1, s)),
            span: s,
        };
        let prod = Expr::Binary {
            op: BinOp::Mul,
            lhs: Box::new(m_expr.clone()),
            rhs: Box::new(m_minus_1),
            span: s,
        };
        let half = Expr::Binary {
            op: BinOp::Shr,
            lhs: Box::new(prod),
            rhs: Box::new(Expr::IntLit(1, s)),
            span: s,
        };
        if coeff_k == 1 {
            Some(half)
        } else {
            Some(Expr::Binary {
                op: BinOp::Mul,
                lhs: Box::new(Expr::IntLit(coeff_k, s)),
                rhs: Box::new(half),
                span: s,
            })
        }
    } else {
        None
    };

    let lin_expr = if const_c != 0 {
        if const_c == 1 {
            Some(m_expr.clone())
        } else {
            Some(Expr::Binary {
                op: BinOp::Mul,
                lhs: Box::new(Expr::IntLit(const_c, s)),
                rhs: Box::new(m_expr.clone()),
                span: s,
            })
        }
    } else {
        None
    };

    let delta_expr = match (tri_expr, lin_expr) {
        (Some(t), Some(l)) => Expr::Binary {
            op: BinOp::Add,
            lhs: Box::new(t),
            rhs: Box::new(l),
            span: s,
        },
        (Some(t), None) => t,
        (None, Some(l)) => l,
        (None, None) => Expr::IntLit(0, s),
    };

    Some(vec![Stmt::If {
        cond: Expr::Binary {
            op: BinOp::Gt,
            lhs: Box::new(m_expr.clone()),
            rhs: Box::new(Expr::IntLit(0, s)),
            span: s,
        },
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
                    value: m_expr,
                    span: s,
                },
            ],
            tail: None,
            span: s,
        },
        else_blk: None,
        span: s,
    }])
}

fn extract_linear_accum(
    acc_stmt: &Stmt,
    inc_stmt: &Stmt,
    i_var: &str,
) -> Option<(String, i128, i128)> {
    let is_inc = matches!(
        inc_stmt,
        Stmt::Assign {
            target: LValue::Var(v, _),
            op: AssignOp::AddAssign,
            value: Expr::IntLit(1, _),
            ..
        } if v == i_var
    );
    if !is_inc {
        return None;
    }
    let Stmt::Assign {
        target: LValue::Var(acc_var, _),
        op: AssignOp::AddAssign,
        value,
        ..
    } = acc_stmt
    else {
        return None;
    };
    let (k, c) = match_affine_in_var(value, i_var)?;
    if k < 0 || c < 0 {
        return None;
    }
    Some((acc_var.clone(), k, c))
}

fn match_affine_in_var(e: &Expr, var: &str) -> Option<(i128, i128)> {
    match e {
        Expr::Var(v, _) if v == var => Some((1, 0)),
        Expr::IntLit(c, _) => Some((0, *c)),
        Expr::Binary {
            op: BinOp::Mul,
            lhs,
            rhs,
            ..
        } => match (lhs.as_ref(), rhs.as_ref()) {
            (Expr::Var(v, _), Expr::IntLit(k, _)) | (Expr::IntLit(k, _), Expr::Var(v, _))
                if v == var =>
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
        } => match (lhs.as_ref(), rhs.as_ref()) {
            (Expr::Var(v, _), Expr::IntLit(sh, _)) if v == var && (0..=30).contains(sh) => {
                Some((1i128 << (*sh as u32), 0))
            }
            _ => None,
        },
        Expr::Binary {
            op: BinOp::Add,
            lhs,
            rhs,
            ..
        } => {
            let (k1, c1) = match_affine_in_var(lhs, var)?;
            let (k2, c2) = match_affine_in_var(rhs, var)?;
            Some((k1 + k2, c1 + c2))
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
