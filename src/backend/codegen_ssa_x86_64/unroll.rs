//! 4× counting-loop unroll detector for SSA-Direct x86_64 codegen.

use super::*;

pub(super) struct X86UnrollPlan {
    pub(super) header: BlockId,
    pub(super) latch: BlockId,
    pub(super) body_chain: Vec<BlockId>,
    pub(super) iv_phi: ValueId,
    pub(super) limit_val: ValueId,
}

pub(super) fn detect_unrollable_loops_x86(
    ssa: &SsaFn,
    loops: &[(BlockId, BlockId, BTreeSet<BlockId>)],
    inst_by_id: &HashMap<ValueId, &SsaInst>,
    const_ints: &HashMap<ValueId, i128>,
    val_types: &HashMap<ValueId, SsaType>,
    fused_cmps: &BTreeSet<ValueId>,
) -> HashMap<BlockId, X86UnrollPlan> {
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
            X86UnrollPlan {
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

/// Keep four pairs in XMM0..3 and their common stride in XMM4.
pub(in crate::backend) fn emit_fill(
    code: &mut Vec<u8>,
    fill: super::super::vec_stream::Fill,
    handle: u8,
    iv: u8,
    limit: u8,
) {
    use super::super::vec_stream::Fill;
    emit_mov_rr(code, RDX, limit);
    emit_alu_ri32(code, 5, RDX, 8);
    code.extend_from_slice(&[0x0f, 0x80 | CC_B, 0, 0, 0, 0]);
    let short = code.len() - 4;
    emit_cmp_rr(code, iv, RDX);
    code.extend_from_slice(&[0x0f, 0x80 | CC_A, 0, 0, 0, 0]);
    let empty = code.len() - 4;
    emit_load_mem_off(code, RSI, handle, 0);
    code.extend_from_slice(&[
        rex(true, RSI, iv, RSI),
        0x8d,
        modrm(0, RSI, 4),
        modrm(3, iv, RSI),
    ]);
    match fill {
        Fill::Index => {
            emit_movq_xmm_gpr(code, 0, iv);
            emit_mov_rr(code, RAX, iv);
            emit_alu_ri32(code, 0, RAX, 1);
            emit_movq_xmm_gpr(code, 1, RAX);
            code.extend_from_slice(&[0x66, 0x0f, 0x6c, 0xc1]); // PUNPCKLQDQ XMM0, XMM1
            emit_mov_ri64(code, RAX, 2);
            emit_movq_xmm_gpr(code, 4, RAX);
            code.extend_from_slice(&[0x66, 0x0f, 0x6c, 0xe4]); // PUNPCKLQDQ XMM4, XMM4
            for r in 1..4 {
                code.extend_from_slice(&[0x66, 0x0f, 0x6f, modrm(3, r, r - 1)]); // MOVDQA
                code.extend_from_slice(&[0x66, 0x0f, 0xd4, modrm(3, r, 4)]); // PADDQ
            }
            code.extend_from_slice(&[0x66, 0x0f, 0x73, 0xf4, 2]); // PSLLQ XMM4, 2
        }
        Fill::Constant(bits) => {
            emit_mov_ri64(code, RAX, bits);
            emit_movq_xmm_gpr(code, 0, RAX);
            code.extend_from_slice(&[0x66, 0x0f, 0x6c, 0xc0]); // PUNPCKLQDQ XMM0, XMM0
        }
    }
    let top = code.len();
    code.extend_from_slice(&[0xf3, 0x0f, 0x7f, 0x06]); // MOVDQU [RSI], XMM0
    for pair in 1..4 {
        let src = if matches!(fill, Fill::Index) { pair } else { 0 };
        code.extend_from_slice(&[0xf3, 0x0f, 0x7f, modrm(1, src, RSI), pair * 16]);
    }
    if matches!(fill, Fill::Index) {
        for r in 0..4 {
            code.extend_from_slice(&[0x66, 0x0f, 0xd4, modrm(3, r, 4)]); // PADDQ
        }
    }
    emit_alu_ri32(code, 0, RSI, 64);
    emit_alu_ri32(code, 0, iv, 8);
    emit_cmp_rr(code, iv, RDX);
    code.extend_from_slice(&[0x0f, 0x80 | CC_BE]);
    let back = top as i32 - code.len() as i32 - 4;
    code.extend_from_slice(&back.to_le_bytes());
    for site in [short, empty] {
        let skip = (code.len() - site - 4) as i32;
        code[site..site + 4].copy_from_slice(&skip.to_le_bytes());
    }
}
