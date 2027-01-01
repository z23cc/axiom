//! Forward a private, fully initialized word vector into its wrapping sum.
//! Keep allocation, cleanup and evaluation of each element at the original sites.

use super::*;

impl SsaLowering<'_> {
    // LLVM also uses lower_full_native. Only the direct machine-code backends
    // need a scalar reduction here.
    pub(crate) fn lower_full_fast(
        &self,
        f: &FnDef,
        counter: &mut usize,
    ) -> Result<(SsaFn, Vec<SsaFn>, bool), String> {
        let (mut body, mut workers) = self.lower_full_direct(f, counter)?;
        let fused = body.fuse_vec_sum() > 0;
        for worker in &mut workers {
            worker.fuse_vec_sum();
        }
        Ok((body, workers, fused))
    }
}

// Direct SSA retains Vec methods, full SSA has runtime calls.
fn vector_call(op: &SsaOp) -> Option<(ValueId, &str)> {
    match op {
        SsaOp::MethodCall {
            receiver_val: Some(v),
            method,
            args,
            ..
        } if args.is_empty() => Some((*v, method)),
        SsaOp::RuntimeCall { callee, args } => {
            let [(ParamMode::Read, v)] = args.as_slice() else {
                return None;
            };
            let method = callee.strip_prefix("axiom_vec_")?;
            Some((
                *v,
                if method == "sum" {
                    "wrapping_sum"
                } else {
                    method
                },
            ))
        }
        _ => None,
    }
}

struct Fill {
    header: BlockId,
    body: BlockId,
    exit: BlockId,
    store: usize,
    value: ValueId,
    initial: (BlockId, ValueId),
}

impl SsaFn {
    pub(crate) fn fuse_vec_sum(&mut self) -> usize {
        if !self
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .any(|i| matches!(vector_call(&i.op), Some((_, "wrapping_sum"))))
        {
            return 0;
        }
        let mut defs = vec![None; self.next_val];
        let mut uses = vec![0usize; self.next_val];
        for b in &self.blocks {
            for phi in &b.phis {
                for &(_, v) in &phi.incoming {
                    uses[v] += 1;
                }
            }
            if let Terminator::Return(Some(v)) | Terminator::Branch { cond: v, .. } = b.term {
                uses[v] += 1;
            }
            for i in &b.insts {
                defs[i.id] = Some(&i.op);
                // Neither operation observes the contents or retains the handle.
                if !matches!(vector_call(&i.op), Some((_, "clear" | "drop" | "__drop"))) {
                    i.op.visit_operands(|v| uses[v] += 1);
                }
            }
        }
        let types = self.value_types_map();
        let fills: Vec<_> = self
            .blocks
            .iter()
            .filter_map(|header| self.match_fill(header, &defs, &types, &uses))
            .collect();
        for fill in &fills {
            // Reuse the sum's ID for the dominating phi, so all consumers
            // (including other phi inputs) already refer to the final value.
            let exit = &mut self.blocks[fill.exit];
            let sum = exit.insts[1].id;
            exit.insts.drain(..2);
            let update = &mut self.blocks[fill.body].insts[fill.store];
            update.ty = SsaType::U64;
            update.op = SsaOp::BinOp {
                op: BinOp::WrapAdd,
                lhs: sum,
                rhs: fill.value,
            };
            let next = update.id;
            self.blocks[fill.header].phis.push(PhiNode {
                id: sum,
                var_name: format!("__vec_sum_{sum}"),
                ty: SsaType::U64,
                incoming: vec![fill.initial, (fill.body, next)],
            });
        }
        self.modified |= !fills.is_empty();
        fills.len()
    }

    fn match_fill(
        &self,
        header: &BasicBlock,
        defs: &[Option<&SsaOp>],
        types: &[Option<&SsaType>],
        uses: &[usize],
    ) -> Option<Fill> {
        let Terminator::Branch {
            cond,
            then_bb,
            else_bb,
        } = header.term
        else {
            return None;
        };
        let body = &self.blocks[then_bb];
        let exit = &self.blocks[else_bb];
        if body.term != Terminator::Jump(header.id)
            || body.preds != [header.id]
            || exit.preds != [header.id]
            || header.preds.len() != 2
        {
            return None;
        }
        let &SsaOp::BinOp {
            op: BinOp::Lt,
            lhs: iv,
            rhs: limit,
        } = defs[cond]?
        else {
            return None;
        };
        let phi = header
            .phis
            .iter()
            .find(|p| p.id == iv && p.ty == SsaType::U64)?;
        let &initial = phi.incoming.iter().find(|&&(b, _)| b != then_bb)?;
        let &(_, next) = phi.incoming.iter().find(|&&(b, _)| b == then_bb)?;
        let &SsaOp::BinOp {
            op: BinOp::WrapAdd | BinOp::Add,
            lhs,
            rhs,
        } = defs[next]?
        else {
            return None;
        };
        if lhs != iv
            || !matches!(defs[rhs], Some(SsaOp::ConstInt(1)))
            || !matches!(defs[initial.1], Some(SsaOp::ConstInt(0)))
        {
            return None;
        }

        // The capacity pass emits this pair only for an unconditional fill
        // from index zero. Do not infer capacity from unchecked writes alone.
        let [length, sum, ..] = exit.insts.as_slice() else {
            return None;
        };
        let SsaOp::MethodCall {
            receiver_val: Some(v),
            method,
            args,
            ..
        } = &length.op
        else {
            return None;
        };
        if method != "__set_len"
            || args.as_slice() != [(ParamMode::Read, limit)]
            || uses[length.id] != 0
            || sum.ty != SsaType::U64
        {
            return None;
        }
        if vector_call(&sum.op) != Some((*v, "wrapping_sum")) {
            return None;
        }
        // Exactly the store, set_len and sum. Copies, aliases, calls,
        // additional reads, phi edges and returns all defeat the proof.
        let private = match defs[*v]? {
            SsaOp::RuntimeCall { callee, .. } => callee == "axiom_vec_with_capacity",
            SsaOp::MethodCall {
                receiver_val: None,
                receiver_name,
                method,
                ..
            } => receiver_name == "Vec" && method == "with_capacity",
            _ => false,
        };
        if uses[*v] != 3 || !private {
            return None;
        }
        let (store, value) = body
            .insts
            .iter()
            .enumerate()
            .find_map(|(n, i)| match i.op {
                SsaOp::VecSet {
                    vec_val,
                    idx,
                    val,
                    unchecked: true,
                    ..
                } if vec_val == *v
                    && idx == iv
                    && uses[i.id] == 0
                    && types[val] == Some(&SsaType::U64) =>
                {
                    Some((n, val))
                }
                _ => None,
            })?;
        Some(Fill {
            header: header.id,
            body: then_bb,
            exit: else_bb,
            store,
            value,
            initial,
        })
    }
}

// Fuse two same-index reads and a non-trapping map into one stream. Every
// instruction must belong to the map or the surrounding reduction. In
// particular, an earlier checked map may fault before the accumulator does.
pub(super) fn match_map_reduce(
    prefix: &[SsaInst],
    defs: &HashMap<ValueId, usize>,
    excluded: &BTreeSet<usize>,
    rhs_val: ValueId,
    iv_slot: ValueId,
    acc_slot: ValueId,
    allocas: &BTreeSet<ValueId>,
) -> Option<SsaSimdKind> {
    let &map = defs.get(&rhs_val)?;
    let SsaOp::BinOp { op, lhs, rhs } = prefix[map].op else {
        return None;
    };
    if prefix[map].may_overflow() || prefix[map].ty != SsaType::U64 {
        return None;
    }
    let op = match op {
        BinOp::BitXor => VecSimdOp::BitXor,
        BinOp::BitAnd => VecSimdOp::BitAnd,
        BinOp::BitOr => VecSimdOp::BitOr,
        BinOp::WrapAdd | BinOp::Add => VecSimdOp::Add,
        BinOp::WrapSub | BinOp::Sub => VecSimdOp::Sub,
        _ => return None,
    };
    let mut used = excluded.clone();
    used.insert(map);
    let mut read = |value| {
        let &get = defs.get(&value)?;
        if prefix[get].ty != SsaType::U64 {
            return None;
        }
        let SsaOp::VecGet {
            vec_val,
            idx,
            unchecked,
            ..
        } = prefix[get].op
        else {
            return None;
        };
        used.insert(get);
        let &index = defs.get(&idx)?;
        if !matches!(prefix[index].op, SsaOp::Load {ptr, ..} if ptr == iv_slot) {
            return None;
        }
        used.insert(index);
        let slot = if let Some(&load) = defs.get(&vec_val) {
            let SsaOp::Load { ptr, .. } = prefix[load].op else {
                return None;
            };
            if ptr == iv_slot
                || ptr == acc_slot
                || (!allocas.contains(&ptr) && defs.contains_key(&ptr))
            {
                return None;
            }
            used.insert(load);
            Some(ptr)
        } else {
            None
        };
        Some((vec_val, slot, !unchecked, get))
    };
    let (a_vec, a_slot, checked_a, first) = read(lhs)?;
    let (b_vec, b_slot, checked_b, second) = read(rhs)?;
    if first > second || used.len() != prefix.len() {
        return None;
    }
    Some(SsaSimdKind::VecMapReduce {
        a_vec,
        a_slot,
        b_vec,
        b_slot,
        checked_a,
        checked_b,
        op,
    })
}
