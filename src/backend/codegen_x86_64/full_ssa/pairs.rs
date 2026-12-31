use super::*;

impl X86Emitter {
    fn pair_branch(&mut self, condition: u8) -> usize {
        self.emit(&[0x0f, condition]);
        let pos = self.code.len();
        self.emit_i32(0);
        pos
    }

    pub(super) fn emit_pair_groups(
        &mut self,
        ssa: &SsaFn,
        head: &BasicBlock,
        layout: &X86FullSsaLayout,
    ) {
        let Some(p) = crate::backend::vec_stream::pair_reduction(
            ssa,
            head,
            &layout.const_ints,
            &layout.val_types,
            |vec, _, _| vec,
        ) else {
            return;
        };
        let lane = match p.op {
            BinOp::WrapMul => None,
            BinOp::WrapAdd => Some(0xd4), // paddq
            BinOp::WrapSub => Some(0xfb), // psubq
            BinOp::BitAnd => Some(0xdb),
            BinOp::BitOr => Some(0xeb),
            BinOp::BitXor => Some(0xef),
            _ => return,
        };
        // SSE2 packed combine and corresponding scalar op on the seed.
        let (combine, finish) = match p.fold {
            BinOp::WrapAdd => (0xd4, 0x01),
            BinOp::BitAnd => (0xdb, 0x21),
            BinOp::BitOr => (0xeb, 0x09),
            BinOp::BitXor => (0xef, 0x31),
            _ => return,
        };
        // RDI/RSI hold the input handles, RDX the exclusive limit, RCX the
        // cursor and R8 the seed. No phi is changed before all guards pass.
        for (arg, id) in [p.bases[0], p.bases[1], p.end, p.iv, p.sum]
            .into_iter()
            .enumerate()
        {
            self.emit_load_val_word_argreg(layout, id, 0, arg);
        }
        self.emit(&[0x48, 0x39, 0xd1]); // cmp rcx,rdx
        let empty = self.pair_branch(0x83);
        self.emit(&[0x49, 0x89, 0xd1, 0x49, 0x29, 0xc9, 0x49, 0xc1, 0xe9, 2]); // r9 = (end-iv)/4
        let short = self.pair_branch(0x84);
        self.emit(&[0x48, 0x85, 0xff]);
        let null_a = self.pair_branch(0x84);
        self.emit(&[0x48, 0x39, 0x57, 8]);
        let small_a = self.pair_branch(0x82);
        self.emit(&[0x48, 0x85, 0xf6]);
        let null_b = self.pair_branch(0x84);
        self.emit(&[0x48, 0x39, 0x56, 8]);
        let small_b = self.pair_branch(0x82);
        self.emit(&[0x48, 0x8b, 0x3f, 0x48, 0x8b, 0x36]); // load both data pointers
        let top = if let Some(op) = lane {
            self.simd_loops_vectorized += 1;
            // PCMPEQD gives all ones for AND. PXOR zeroes the other folds.
            let init = if p.fold == BinOp::BitAnd { 0x76 } else { 0xef };
            self.emit(&[0x66, 0x0f, init, 0xd2, 0x66, 0x0f, init, 0xdb]);
            let top = self.code.len();
            for (offset, dst) in [(0, 0xd0), (16, 0xd8)] {
                // Nonzero starts can be unaligned. Keep separate accumulators.
                self.emit(&[0xf3, 0x0f, 0x6f, 0x44, 0xcf, offset]); // movdqu xmm0,[rdi+rcx*8+offset]
                self.emit(&[0xf3, 0x0f, 0x6f, 0x4c, 0xce, offset]); // movdqu xmm1,[rsi+rcx*8+offset]
                self.emit(&[0x66, 0x0f, op, 0xc1]);
                self.emit(&[0x66, 0x0f, combine, dst]);
            }
            top
        } else {
            self.emit(&[0x45, 0x31, 0xd2]); // xor r10d,r10d
            let top = self.code.len();
            for offset in [0, 8, 16, 24] {
                self.emit(&[0x48, 0x8b, 0x44, 0xcf, offset]); // mov rax,[rdi+rcx*8+offset]
                self.emit(&[0x48, 0x0f, 0xaf, 0x44, 0xce, offset]); // low 64 bits of product
                self.emit(&[0x49, 0x01, if offset & 8 == 0 { 0xc0 } else { 0xc2 }]);
                // alternate r8/r10
            }
            top
        };
        self.emit(&[0x48, 0x83, 0xc1, 4, 0x49, 0xff, 0xc9]); // rcx += 4, dec r9
        let again = self.pair_branch(0x85);
        self.patch_rel32(again, top);
        if lane.is_some() {
            self.emit(&[0x66, 0x0f, combine, 0xd3]); // fold xmm3 into xmm2
            self.emit(&[0x66, 0x0f, 0x70, 0xc2, 0x4e]); // swap qwords into xmm0
            self.emit(&[0x66, 0x0f, combine, 0xd0]);
            self.emit(&[0x66, 0x48, 0x0f, 0x7e, 0xd0]); // movq rax,xmm2
            self.emit(&[0x49, finish, 0xc0]); // fold into r8 once
        } else {
            self.emit(&[0x4d, 0x01, 0xd0]); // add r8,r10
        }
        self.emit_mov_rr(0, 8);
        self.emit_store_val_word_rax(layout, p.sum, 0);
        self.emit_mov_rr(0, 1);
        self.emit_store_val_word_rax(layout, p.iv, 0);
        // A failed guard enters the original scalar header with untouched
        // inputs, preserving the order and index of a failing read.
        for pos in [empty, short, null_a, small_a, null_b, small_b] {
            self.patch_rel32(pos, self.code.len());
        }
        self.reg_cache.clear();
    }
}
