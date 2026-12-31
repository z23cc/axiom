//! 4× counting-loop unroll detector for SSA-Direct ARM64 codegen.

use super::*;

pub(super) struct UnrollPlan {
    pub(super) header: BlockId,
    pub(super) latch: BlockId,
    pub(super) body_chain: Vec<BlockId>,
    pub(super) iv_phi: ValueId,
    pub(super) limit_val: ValueId,
}

pub(super) fn detect_unrollable_loops(
    ssa: &SsaFn,
    loops: &[(BlockId, BlockId, BTreeSet<BlockId>)],
    inst_by_id: &HashMap<ValueId, &SsaInst>,
    const_ints: &HashMap<ValueId, i128>,
    val_types: &HashMap<ValueId, SsaType>,
    fused_cmps: &BTreeSet<ValueId>,
) -> HashMap<BlockId, UnrollPlan> {
    let mut plans = HashMap::new();
    for (_pre, header, lbody) in loops {
        if plans.contains_key(header) {
            continue;
        }
        let Terminator::Branch {
            cond,
            then_bb,
            else_bb,
        } = ssa.blocks[*header].term
        else {
            continue;
        };
        if !fused_cmps.contains(&cond) || !lbody.contains(&then_bb) || lbody.contains(&else_bb) {
            continue;
        }
        if ssa.blocks[*header].insts.len() != 1 {
            continue;
        }
        let Some(SsaInst {
            op:
                SsaOp::BinOp {
                    op: BinOp::Lt,
                    lhs: iv_phi,
                    rhs: limit_val,
                },
            ..
        }) = inst_by_id.get(&cond)
        else {
            continue;
        };
        if val_types.get(iv_phi) != Some(&SsaType::U64)
            || val_types.get(limit_val) != Some(&SsaType::U64)
        {
            continue;
        }
        let lim_in_loop = lbody.iter().any(|&b| {
            ssa.blocks[b].phis.iter().any(|p| p.id == *limit_val)
                || ssa.blocks[b].insts.iter().any(|i| i.id == *limit_val)
        });
        if lim_in_loop {
            continue;
        }
        let mut chain = Vec::new();
        let mut cur = then_bb;
        let mut ok = true;
        let mut total_insts = 0usize;
        while cur != *header {
            if !lbody.contains(&cur) || chain.contains(&cur) || !ssa.blocks[cur].phis.is_empty() {
                ok = false;
                break;
            }
            for inst in &ssa.blocks[cur].insts {
                if matches!(
                    inst.op,
                    SsaOp::RuntimeCall { .. } | SsaOp::Call { .. } | SsaOp::MethodCall { .. }
                ) {
                    ok = false;
                    break;
                }
                total_insts += 1;
            }
            if !ok || total_insts > 24 {
                ok = false;
                break;
            }
            chain.push(cur);
            match ssa.blocks[cur].term {
                Terminator::Jump(next) => cur = next,
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok || chain.is_empty() {
            continue;
        }
        let latch = *chain.last().unwrap();
        let step_is_one = ssa.blocks[*header].phis.iter().any(|phi| {
            if phi.id != *iv_phi {
                return false;
            }
            if let Some(&(_, next_v)) = phi.incoming.iter().find(|(p, _)| *p == latch) {
                if let Some(SsaInst {
                    op:
                        SsaOp::BinOp {
                            op: BinOp::Add | BinOp::WrapAdd,
                            lhs: a,
                            rhs: b,
                        },
                    ..
                }) = inst_by_id.get(&next_v)
                {
                    return (*a == *iv_phi && const_ints.get(b) == Some(&1))
                        || (*b == *iv_phi && const_ints.get(a) == Some(&1));
                }
            }
            false
        });
        if !step_is_one {
            continue;
        }
        plans.insert(
            *header,
            UnrollPlan {
                header: *header,
                latch,
                body_chain: chain,
                iv_phi: *iv_phi,
                limit_val: *limit_val,
            },
        );
    }
    plans
}

/// Four independent pairs, with the first pair starting at the actual IV.
pub(in crate::backend) fn emit_fill(
    words: &mut Vec<u32>,
    fill: super::super::vec_stream::Fill,
    handle: u32,
    iv: u32,
    limit: u32,
) {
    use super::super::vec_stream::Fill;
    words.push(enc_subs_imm(17, limit, 8));
    let short = words.len();
    words.push(0);
    words.push(enc_cmp_reg(iv, 17));
    let empty = words.len();
    words.push(0);
    words.push(enc_ldr_x_uoff(3, handle, 0));
    words.push(enc_add_reg_lsl(3, 3, iv, 3));
    match fill {
        Fill::Index => {
            words.push(0x4e08_0c00 | (iv << 5)); // DUP V0.2D, iv
            words.push(enc_add_imm(15, iv, 1));
            words.push(0x4e18_1de0); // MOV V0.D[1], X15
            emit_imm64_reg(words, 15, 2);
            words.push(0x4e08_0de4); // DUP V4.2D, X15
            for r in 1..4 {
                words.push(0x4ee4_8400 | ((r - 1) << 5) | r); // ADD Vn.2D, Vprev.2D, V4.2D
            }
            words.push(0x4f42_5484); // SHL V4.2D, V4.2D, #2
        }
        Fill::Constant(bits) => {
            emit_imm64_reg(words, 15, bits);
            words.push(0x4e08_0de0); // DUP V0.2D, X15
        }
    }
    let top = words.len();
    match fill {
        Fill::Index => {
            words.push(0xad01_0c62); // STP Q2, Q3, [X3, #32]
            words.push(0xac82_0460); // STP Q0, Q1, [X3], #64
            for r in 0..4 {
                words.push(0x4ee4_8400 | (r << 5) | r); // ADD Vn.2D, Vn.2D, V4.2D
            }
        }
        Fill::Constant(_) => {
            words.push(0xad01_0060); // STP Q0, Q0, [X3, #32]
            words.push(0xac82_0060); // STP Q0, Q0, [X3], #64
        }
    }
    words.push(enc_add_imm(iv, iv, 8));
    words.push(enc_cmp_reg(iv, 17));
    words.push(enc_b_cond(words.len(), top, COND_LS));
    words[short] = enc_b_cond(short, words.len(), COND_CC);
    words[empty] = enc_b_cond(empty, words.len(), COND_HI);
}
