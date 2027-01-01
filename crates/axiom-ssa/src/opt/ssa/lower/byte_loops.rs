//! Recognize complete, single-input byte kernels after slot promotion. Consume
//! every nonconstant instruction in execution order, including the tail and
//! buffer cleanup. An extra effect, trapping operation or exit rejects the match.
use super::*;
use BinOp::*;
use Terminator::*;

pub(super) fn accelerate(f: &mut SsaFn, span: Span) {
    let [(_, SsaType::Ptr(ty), data)] = f.params.as_slice() else {
        return;
    };
    if ty != "Vec<u8>" || f.param_modes != [ParamMode::Read] || f.entry != 0 {
        return;
    }
    let symbol = match (&f.ret_ty, f.blocks.len()) {
        (SsaType::U64, 7..=10) => crc(f, *data),
        (SsaType::Str, 10) => base64(f, *data),
        _ => None,
    };
    let Some(symbol) = symbol else { return };
    let result = f.next_val;
    f.next_val += 1;
    f.blocks.truncate(1);
    let entry = &mut f.blocks[0];
    entry.insts.retain(|i| i.id == *data);
    entry.insts.push(SsaInst {
        id: result,
        ty: f.ret_ty.clone(),
        op: SsaOp::RuntimeCall {
            callee: symbol.into(),
            args: vec![(ParamMode::Read, *data)],
        },
        span,
    });
    entry.term = Return(Some(result));
    f.rebuild_cfg_edges();
    f.compute_dominators();
    f.verify_after("byte_loops");
}

// Constants may move to the preheader. Compare their values at each use.
struct Kernel<'a> {
    ints: BTreeMap<ValueId, i128>,
    strings: BTreeMap<ValueId, &'a str>,
    blocks: &'a [BasicBlock],
}

impl<'a> Kernel<'a> {
    fn new(f: &'a SsaFn, phis: &[usize]) -> Option<Self> {
        let mut k = Self {
            ints: BTreeMap::new(),
            strings: BTreeMap::new(),
            blocks: &f.blocks,
        };
        for (idx, b) in f.blocks.iter().enumerate() {
            if b.phis.len() != *phis.get(idx).unwrap_or(&0) {
                return None;
            }
            for i in &b.insts {
                match &i.op {
                    SsaOp::ConstInt(n) if i.ty == SsaType::U64 => {
                        k.ints.insert(i.id, *n);
                    }
                    SsaOp::ConstStr(s) if i.ty == SsaType::Str => {
                        k.strings.insert(i.id, s);
                    }
                    _ => {}
                }
            }
        }
        Some(k)
    }

    fn block(&self, id: usize) -> Block<'_> {
        let b = &self.blocks[id];
        Block {
            k: self,
            b,
            insts: b.insts.iter(),
        }
    }

    fn phi(
        &self,
        header: usize,
        pre: usize,
        init: ValueId,
        back: usize,
    ) -> Option<(ValueId, ValueId)> {
        self.blocks[header].phis.iter().find_map(|p| {
            let &[(a, x), (b, y)] = p.incoming.as_slice() else {
                return None;
            };
            (p.ty == SsaType::U64 && (a, x, b) == (pre, init, back)).then_some((p.id, y))
        })
    }

    fn int(&self, n: i128) -> Option<ValueId> {
        self.ints
            .iter()
            .find_map(|(&id, &v)| (n == v).then_some(id))
    }
}

struct Block<'a> {
    k: &'a Kernel<'a>,
    b: &'a BasicBlock,
    insts: std::slice::Iter<'a, SsaInst>,
}

impl Block<'_> {
    fn next(&mut self) -> Option<&SsaInst> {
        self.insts
            .find(|i| !self.k.ints.contains_key(&i.id) && !self.k.strings.contains_key(&i.id))
    }
    fn end(mut self, term: Terminator) -> Option<()> {
        (self.next().is_none() && self.b.term == term).then_some(())
    }
    fn param(&mut self, data: ValueId) -> Option<()> {
        let i = self.next()?;
        (i.id == data && matches!(i.op, SsaOp::Param(0, _))).then_some(())
    }
    fn bin(&mut self, expected: BinOp, a: ValueId, b: ValueId) -> Option<ValueId> {
        let i = self.next()?;
        let SsaOp::BinOp { op, lhs, rhs } = i.op else {
            return None;
        };
        let ty = if matches!(op, Lt | Le | Eq | Ne) {
            SsaType::Bool
        } else {
            SsaType::U64
        };
        (i.ty == ty && op == expected && lhs == a && rhs == b).then_some(i.id)
    }
    fn imm(&mut self, op: BinOp, a: ValueId, n: i128) -> Option<ValueId> {
        self.bin(op, a, self.k.int(n)?)
    }
    fn call(&mut self, name: &str, values: &[ValueId]) -> Option<ValueId> {
        let i = self.next()?;
        let SsaOp::RuntimeCall { callee, args } = &i.op else {
            return None;
        };
        (callee == name
            && args
                .iter()
                .copied()
                .eq(values.iter().map(|&v| (ParamMode::Read, v))))
        .then_some(i.id)
    }
    fn branch(self, cond: ValueId, then_bb: usize, else_bb: usize) -> Option<()> {
        self.end(Branch {
            cond,
            then_bb,
            else_bb,
        })
    }
}

fn crc(f: &SsaFn, data: ValueId) -> Option<&'static str> {
    let k = Kernel::new(f, &[0, 2, 0, 0, 2])?;
    let mut entry = k.block(0);
    entry.param(data)?;
    entry.end(Jump(1))?;
    let mask = k.int(0xffff_ffff)?;
    let zero = k.int(0)?;
    let (crc, updated) = k.phi(1, 0, mask, 6)?;
    let (i, next) = k.phi(1, 0, zero, 6)?;
    let mut h = k.block(1);
    let len = h.call("axiom_vec_u8_len", &[data])?;
    let cond = h.bin(Lt, i, len)?;
    h.branch(cond, 2, 3)?;
    let mut load = k.block(2);
    let byte = load.call("axiom_vec_u8_get", &[data, i])?;
    let start = load.bin(BitXor, crc, byte)?;
    load.end(Jump(4))?;
    let mut exit = k.block(3);
    let result = exit.bin(BitXor, crc, mask)?;
    exit.end(Return(Some(result)))?;
    let (state, step) = k.phi(4, 2, start, 5)?;
    let (bit, inc) = k.phi(4, 2, zero, 5)?;
    let mut inner = k.block(4);
    let cond = inner.imm(Lt, bit, 8)?;
    inner.branch(cond, 5, 6)?;
    let mut b = k.block(5);
    let low = b.imm(BitAnd, state, 1)?;
    let test = b.imm(Eq, low, 1)?;
    let shifted = b.imm(Shr, state, 1)?;
    let (poly, symbol) = if let Some(p) = k.int(0xedb8_8320) {
        (p, "axiom_vec_u8_crc32")
    } else {
        (k.int(0x82f6_3b78)?, "axiom_vec_u8_crc32c")
    };
    let xor = b.bin(BitXor, shifted, poly)?;
    let select = b.next()?;
    if select.id != step
        || select.ty != SsaType::U64
        || !matches!(select.op,SsaOp::Select{cond,then_val,else_val} if (cond,then_val,else_val)==(test,xor,shifted))
    {
        return None;
    }
    if b.imm(WrapAdd, bit, 1)? != inc || state != updated {
        return None;
    }
    b.end(Jump(4))?;
    let mut latch = k.block(6);
    if latch.imm(WrapAdd, i, 1)? != next {
        return None;
    }
    latch.end(Jump(1))?;
    Some(symbol)
}

fn base64(f: &SsaFn, data: ValueId) -> Option<&'static str> {
    let k = Kernel::new(f, &[0, 1])?;
    let mut entry = k.block(0);
    entry.param(data)?;
    let n = entry.call("axiom_vec_u8_len", &[data])?;
    let padded = entry.imm(WrapAdd, n, 2)?;
    let groups = entry.imm(Div, padded, 3)?;
    let size = entry.imm(WrapMul, groups, 4)?;
    let out = entry.call("axiom_strbuf_with_capacity", &[size])?;
    entry.end(Jump(1))?;
    let zero = k.int(0)?;
    let (i, next) = k.phi(1, 0, zero, 2)?;
    let mut h = k.block(1);
    if h.imm(WrapAdd, i, 3)? != next {
        return None;
    }
    let cond = h.bin(Le, next, n)?;
    h.branch(cond, 2, 3)?;
    let mut tail = k.block(3);
    let rem = tail.bin(Sub, n, i)?;
    let one = tail.imm(Eq, rem, 1)?;
    tail.branch(one, 4, 5)?;
    let mut other = k.block(5);
    let two = other.imm(Eq, rem, 2)?;
    other.branch(two, 7, 8)?;
    k.block(8).end(Jump(9))?;
    k.block(9).end(Jump(6))?;

    let text = |s: &str| {
        k.strings
            .iter()
            .find_map(|(&id, &v)| (s == v).then_some(id))
    };
    let alphabet = text("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/")?;
    for (block, count, target) in [(2, 3, 1), (4, 1, 6), (7, 2, 9)] {
        let mut b = k.block(block);
        let mut bytes = [0; 3];
        for (offset, byte) in bytes.iter_mut().take(count).enumerate() {
            let pos = if offset == 0 {
                i
            } else {
                b.imm(WrapAdd, i, offset as i128)?
            };
            *byte = b.call("axiom_vec_u8_get", &[data, pos])?;
        }
        let [x, y, z] = bytes;
        let mut digits = [0; 4];
        let high = b.imm(Shr, x, 2)?;
        digits[0] = b.imm(BitAnd, high, 63)?;
        let low = b.imm(BitAnd, x, 3)?;
        digits[1] = b.imm(Shl, low, 4)?;
        if count >= 2 {
            let high = b.imm(Shr, y, 4)?;
            let high = b.imm(BitAnd, high, 15)?;
            digits[1] = b.bin(BitOr, digits[1], high)?;
            let low = b.imm(BitAnd, y, 15)?;
            digits[2] = b.imm(Shl, low, 2)?;
        }
        if count == 3 {
            let high = b.imm(Shr, z, 6)?;
            let high = b.imm(BitAnd, high, 3)?;
            digits[2] = b.bin(BitOr, digits[2], high)?;
            digits[3] = b.imm(BitAnd, z, 63)?;
        }
        for &digit in &digits[..=count] {
            let ch = b.call("axiom_str_byte_at", &[alphabet, digit])?;
            b.call("axiom_strbuf_push_byte", &[out, ch])?;
        }
        if count < 3 {
            let padding = text(if count == 1 { "==" } else { "=" })?;
            b.call("axiom_strbuf_push_str", &[out, padding])?;
        }
        b.end(Jump(target))?;
    }
    let mut exit = k.block(6);
    let view = exit.call("axiom_strbuf_as_str", &[out])?;
    let len = exit.call("axiom_strbuf_len", &[out])?;
    let result = exit.call("axiom_str_slice", &[view, zero, len])?;
    exit.call("axiom_strbuf_drop", &[out])?;
    exit.end(Return(Some(result)))?;
    Some("axiom_vec_u8_to_base64")
}
