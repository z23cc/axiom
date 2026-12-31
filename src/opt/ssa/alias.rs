//! Which values can be handles of the same vector. A vector that anything else can hold is in one
//! class with all the others of that kind, so "yes" is the answer for each use not known here.

use super::*;

/// What an operation does to the vector that it is called on. It does not keep the handle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum VecUse {
    Read,
    Write(ValueId),
    Push(ValueId),
    /// Changes the length or the capacity, but no element.
    Resize,
    Any,
}

pub(super) fn vec_use(op: &SsaOp) -> Option<(ValueId, VecUse)> {
    let (vec, method, args) = match op {
        SsaOp::VecGet { vec_val, .. } | SsaOp::VecLen { vec_val, .. } => {
            return Some((*vec_val, VecUse::Read));
        }
        SsaOp::VecSet { vec_val, val, .. } => return Some((*vec_val, VecUse::Write(*val))),
        SsaOp::MethodCall {
            receiver_val: Some(vec),
            method,
            args,
            ..
        } => (*vec, method.as_str(), args.as_slice()),
        SsaOp::RuntimeCall { callee, args } => {
            let ((_, vec), args) = args.split_first()?;
            (*vec, runtime_method(callee)?, args)
        }
        _ => return None,
    };
    let action = match (method, args) {
        (
            "get" | "get_unchecked" | "len" | "sum" | "wrapping_sum" | "sum_f64" | "bytes"
            | "contains" | "contains_f64" | "contains_str",
            _,
        ) => VecUse::Read,
        ("set" | "set_unchecked", [_, (_, val)]) => VecUse::Write(*val),
        ("push" | "push_unchecked", [(_, val)]) => VecUse::Push(*val),
        ("reserve" | "__set_len" | "__drop" | "drop", _) => VecUse::Resize,
        ("pop" | "clear" | "reverse" | "sort" | "sort_i64" | "sort_f64" | "sort_str", _) => {
            VecUse::Any
        }
        _ => return None,
    };
    Some((vec, action))
}

fn runtime_method(callee: &str) -> Option<&str> {
    let method = callee.strip_prefix("axiom_vec_")?;
    let packed = |prefix| method.strip_prefix(prefix);
    Some(packed("u8_").or_else(|| packed("f32_")).unwrap_or(method))
}

fn is_new_vec(op: &SsaOp) -> bool {
    match op {
        SsaOp::MethodCall {
            receiver_val: None,
            receiver_name,
            method,
            ..
        } => {
            receiver_name == "Vec"
                && matches!(
                    method.as_str(),
                    "new" | "new_f64" | "with_capacity" | "with_capacity_f64"
                )
        }
        SsaOp::RuntimeCall { callee, .. } => {
            matches!(
                runtime_method(callee),
                Some("new" | "with_capacity" | "zeroed")
            )
        }
        _ => false,
    }
}

pub(super) struct VecAliases {
    /// Union-find. The last node stands for the vectors that something else can hold.
    parent: Vec<ValueId>,
    handles: Vec<bool>,
    full_ssa: bool,
}

impl VecAliases {
    pub(super) fn new(ssa: &SsaFn) -> Self {
        let mut handles = vec![false; ssa.next_val];
        for (id, ty) in ssa.value_types() {
            handles[id] = matches!(ty, SsaType::Ptr(_) | SsaType::Agg(_));
        }
        let shared = ssa.next_val;
        let own_class = |v| if handles[v] { v } else { shared };
        let mut aliases = Self {
            parent: (0..shared).map(own_class).chain([shared]).collect(),
            handles,
            full_ssa: ssa.is_full_ssa,
        };
        // Two incoming handles can refer to the same allocation.
        for &(_, _, id) in &ssa.params {
            if aliases.handles[id] {
                aliases.join(id, shared);
            }
        }
        for bb in &ssa.blocks {
            for phi in &bb.phis {
                for &(_, v) in &phi.incoming {
                    aliases.join(phi.id, v);
                }
            }
            for inst in &bb.insts {
                match &inst.op {
                    SsaOp::Copy(v) | SsaOp::Coerce { val: v, .. } => aliases.join(inst.id, *v),
                    SsaOp::Select {
                        then_val, else_val, ..
                    } => {
                        aliases.join(inst.id, *then_val);
                        aliases.join(inst.id, *else_val);
                    }
                    op if is_new_vec(op) => {}
                    op => {
                        let mut on = vec_use(op).map(|(vec, _)| vec);
                        op.visit_operands(|v| {
                            if on == Some(v) {
                                on = None;
                            } else {
                                aliases.join(v, shared);
                            }
                        });
                        aliases.join(inst.id, shared);
                    }
                }
            }
        }
        for v in (0..shared).rev() {
            aliases.parent[v] = aliases.parent[aliases.parent[v]];
        }
        aliases
    }

    fn join(&mut self, a: ValueId, b: ValueId) {
        let (a, b) = (self.root(a), self.root(b));
        // The class of the shared vectors keeps its root.
        self.parent[a.min(b)] = a.max(b);
    }

    fn root(&mut self, mut v: ValueId) -> ValueId {
        while self.parent[v] != v {
            self.parent[v] = self.parent[self.parent[v]];
            v = self.parent[v];
        }
        v
    }

    fn class(&self, v: ValueId) -> ValueId {
        self.parent[v]
    }

    /// The class of a vector that only this function can reach, through the values of the class.
    pub(super) fn private_class(&self, vec: ValueId) -> Option<ValueId> {
        Some(self.class(vec)).filter(|&class| class + 1 != self.parent.len())
    }

    pub(super) fn may_resize(&self, op: &SsaOp, vec: ValueId) -> bool {
        let same_class = |v| self.class(v) == self.class(vec);
        match (vec_use(op), op) {
            (Some((_, VecUse::Read | VecUse::Write(_))), _) => false,
            (Some((other, _)), _) => same_class(other),
            (None, SsaOp::Load { .. } | SsaOp::Alloca(_) | SsaOp::FieldAddr { .. }) => false,
            (None, op) if op.is_pure() => false,
            (
                None,
                SsaOp::Call { .. }
                | SsaOp::ExternCall { .. }
                | SsaOp::ParForCall { .. }
                | SsaOp::ParallelCall { .. }
                | SsaOp::Store { .. },
            ) if self.full_ssa => true,
            (None, op) => op
                .operands()
                .into_iter()
                .any(|v| self.handles[v] && same_class(v)),
        }
    }
}
