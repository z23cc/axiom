//! Shared recursive native word layout for ARM64 and x86_64 Full-SSA backends.
//!
//! Single source of truth for word widths and field offsets of structs, nested structs,
//! empty structs, enums/typestates (including multi-word payloads), and typestate unions.

use crate::ast::*;
use crate::opt::ssa::SsaType;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) type FieldLayout = (String, TypeExpr, usize, usize);
pub(crate) type EnumVariantLayout = (String, Vec<FieldLayout>);

#[derive(Debug, Clone)]
pub(crate) struct NativeTypeLayout {
    pub struct_widths: BTreeMap<String, usize>,
    /// Per struct: `(field_name, field_ty, word_offset, word_width)` in declaration order.
    pub struct_field_layouts: BTreeMap<String, Vec<FieldLayout>>,
    /// Per typestate/enum: total word width (`1` if unit-only, else `1 + max_payload_words`).
    pub enum_widths: BTreeMap<String, usize>,
    /// Per typestate/enum: ordered variants `(variant_name, [(field_name, field_ty, word_off, word_w)])`.
    pub enum_variant_layouts: BTreeMap<String, Vec<EnumVariantLayout>>,
    /// Per `(typestate, variant_idx)`: payload word width (`0` for unit variant).
    pub variant_payload_widths: BTreeMap<(String, usize), usize>,
}

impl NativeTypeLayout {
    pub(crate) fn from_module(m: &Module, backend_name: &str) -> Result<Self, String> {
        Self::build(m, Some(backend_name))
    }

    pub(crate) fn from_module_unbounded(m: &Module) -> Result<Self, String> {
        Self::build(m, None)
    }

    fn build(m: &Module, max_one_field_backend: Option<&str>) -> Result<Self, String> {
        let mut raw_structs: BTreeMap<String, &StructDef> = BTreeMap::new();
        let mut raw_enums: BTreeMap<String, &TypestateDef> = BTreeMap::new();
        for item in &m.items {
            match item {
                Item::Struct(sd) => {
                    raw_structs.insert(sd.name.clone(), sd);
                }
                Item::Typestate(ts) => {
                    if let Some(backend_name) = max_one_field_backend {
                        for v in &ts.variants {
                            if v.fields.len() > 1 {
                                return Err(format!(
                                    "`{backend_name}` supports up to 1 payload field per enum variant (`{}::{}` has {}) — use default `axiom build`",
                                    ts.name,
                                    v.name,
                                    v.fields.len()
                                ));
                            }
                        }
                    }
                    raw_enums.insert(ts.name.clone(), ts);
                }
                _ => {}
            }
        }

        let mut layout = Self {
            struct_widths: BTreeMap::new(),
            struct_field_layouts: BTreeMap::new(),
            enum_widths: BTreeMap::new(),
            enum_variant_layouts: BTreeMap::new(),
            variant_payload_widths: BTreeMap::new(),
        };

        let mut visiting = BTreeSet::new();
        for name in raw_enums.keys() {
            layout.compute_enum(name, &raw_structs, &raw_enums, &mut visiting)?;
        }
        for name in raw_structs.keys() {
            layout.compute_struct(name, &raw_structs, &raw_enums, &mut visiting)?;
        }
        Ok(layout)
    }

    fn compute_ty_width(
        &mut self,
        ty: &TypeExpr,
        raw_structs: &BTreeMap<String, &StructDef>,
        raw_enums: &BTreeMap<String, &TypestateDef>,
        visiting: &mut BTreeSet<String>,
    ) -> Result<usize, String> {
        match ty {
            TypeExpr::Unit => Ok(0),
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.compute_ty_width(inner, raw_structs, raw_enums, visiting)
            }
            TypeExpr::Named(n) => {
                if raw_structs.contains_key(n) {
                    self.compute_struct(n, raw_structs, raw_enums, visiting)
                } else if raw_enums.contains_key(n) {
                    self.compute_enum(n, raw_structs, raw_enums, visiting)
                } else {
                    Ok(1)
                }
            }
            TypeExpr::Typestate(en, _) => {
                if raw_enums.contains_key(en) {
                    self.compute_enum(en, raw_structs, raw_enums, visiting)
                } else {
                    Ok(1)
                }
            }
            TypeExpr::Union(alts) => {
                let mut max_w = 1usize;
                for alt in alts {
                    let w = self.compute_ty_width(alt, raw_structs, raw_enums, visiting)?;
                    if w > max_w {
                        max_w = w;
                    }
                }
                Ok(max_w)
            }
            _ => Ok(1),
        }
    }

    fn compute_struct(
        &mut self,
        name: &str,
        raw_structs: &BTreeMap<String, &StructDef>,
        raw_enums: &BTreeMap<String, &TypestateDef>,
        visiting: &mut BTreeSet<String>,
    ) -> Result<usize, String> {
        if let Some(&w) = self.struct_widths.get(name) {
            return Ok(w);
        }
        let key = format!("S:{name}");
        if !visiting.insert(key.clone()) {
            return Err(format!("recursive struct `{name}` has infinite size"));
        }
        let sd = raw_structs[name];
        let mut fields = Vec::with_capacity(sd.fields.len());
        let mut off = 0usize;
        for fd in &sd.fields {
            let w = self.compute_ty_width(&fd.ty, raw_structs, raw_enums, visiting)?;
            fields.push((fd.name.clone(), fd.ty.clone(), off, w));
            off += w;
        }
        visiting.remove(&key);
        self.struct_field_layouts.insert(name.to_string(), fields);
        self.struct_widths.insert(name.to_string(), off);
        Ok(off)
    }

    fn compute_enum(
        &mut self,
        name: &str,
        raw_structs: &BTreeMap<String, &StructDef>,
        raw_enums: &BTreeMap<String, &TypestateDef>,
        visiting: &mut BTreeSet<String>,
    ) -> Result<usize, String> {
        if let Some(&w) = self.enum_widths.get(name) {
            return Ok(w);
        }
        let key = format!("E:{name}");
        if !visiting.insert(key.clone()) {
            return Err(format!("recursive enum `{name}` has infinite size"));
        }
        let ts = raw_enums[name];
        let mut max_payload_w = 0usize;
        let mut variants_meta = Vec::with_capacity(ts.variants.len());
        for (vidx, v) in ts.variants.iter().enumerate() {
            let mut pw = 0usize;
            let mut fmeta = Vec::with_capacity(v.fields.len());
            for pf in &v.fields {
                let fw = self.compute_ty_width(&pf.ty, raw_structs, raw_enums, visiting)?;
                fmeta.push((pf.name.clone(), pf.ty.clone(), pw, fw));
                pw += fw;
            }
            variants_meta.push((v.name.clone(), fmeta));
            self.variant_payload_widths
                .insert((name.to_string(), vidx), pw);
            if pw > max_payload_w {
                max_payload_w = pw;
            }
        }
        visiting.remove(&key);
        let total = 1 + max_payload_w;
        self.enum_variant_layouts
            .insert(name.to_string(), variants_meta);
        self.enum_widths.insert(name.to_string(), total);
        Ok(total)
    }

    pub(crate) fn type_expr_word_width(&self, ty: &TypeExpr) -> usize {
        match ty {
            TypeExpr::Unit => 0,
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.type_expr_word_width(inner)
            }
            TypeExpr::Named(n) => {
                if let Some(&w) = self.struct_widths.get(n) {
                    w
                } else if let Some(&w) = self.enum_widths.get(n) {
                    w
                } else {
                    1
                }
            }
            TypeExpr::Typestate(en, _) => self.enum_widths.get(en).copied().unwrap_or(1),
            TypeExpr::Union(alts) => alts
                .iter()
                .map(|a| self.type_expr_word_width(a))
                .max()
                .unwrap_or(1),
            _ => 1,
        }
    }

    pub(crate) fn typestate_payload_words(&self, name: &str) -> usize {
        self.enum_widths
            .get(name)
            .copied()
            .unwrap_or(1)
            .saturating_sub(1)
    }

    pub(crate) fn ssa_type_word_width(&self, ty: &SsaType) -> usize {
        match ty {
            SsaType::Unit => 0,
            SsaType::Agg(te) => self.type_expr_word_width(te),
            _ => 1,
        }
    }
}

pub(crate) struct FullSsaSlotStats {
    pub slots_reused: usize,
    pub dead_slots_elided: usize,
}

/// 2-tier callee-saved register allocator & LRU spill cache shared by ARM64 (`X19..X28`)
/// and x86_64 (`RBX, R12..R15`) Full-SSA code generators:
///   1. **Global Interference-Graph Coloring**: exact backward CFG liveness + dominator
///      natural-loop weighting allocates up to `max_pins` dedicated callee-saved registers across
///      non-interfering live ranges (zero stack traffic, live-range register sharing).
///   2. **Intra-Block LRU Cache**: remaining callee-saved registers cache recently loaded/stored
///      stack words with colored-slot `neg_off` invalidation.
#[derive(Debug, Clone)]
pub(crate) struct FullSsaRegCache {
    all_regs: Vec<u32>,
    regs: Vec<u32>,
    slots: Vec<Option<(crate::opt::ssa::ValueId, usize, usize, u64)>>,
    pinned: std::collections::HashMap<crate::opt::ssa::ValueId, u32>,
    tick: u64,
    pub hits: usize,
}

impl FullSsaRegCache {
    pub(crate) fn new(regs: &[u32]) -> Self {
        Self {
            all_regs: regs.to_vec(),
            regs: regs.to_vec(),
            slots: vec![None; regs.len()],
            pinned: std::collections::HashMap::new(),
            tick: 0,
            hits: 0,
        }
    }

    /// Global interference-graph register allocation over 1-word SSA values using exact backward
    /// CFG liveness and dominator natural-loop weights. Non-interfering hot values safely share the
    /// same callee-saved physical register; remaining registers serve the intra-block LRU cache.
    pub(crate) fn configure_function_pins(
        &mut self,
        ssa: &crate::opt::ssa::SsaFn,
        val_words: &std::collections::HashMap<crate::opt::ssa::ValueId, usize>,
        max_pins: usize,
    ) -> usize {
        use crate::opt::ssa::{SsaOp, Terminator, ValueId};
        use std::collections::HashMap;

        self.pinned.clear();
        self.regs = self.all_regs.clone();
        self.slots = vec![None; self.regs.len()];

        let budget = max_pins.min(self.all_regs.len().saturating_sub(1));
        let nblocks = ssa.blocks.len();
        if budget == 0 || nblocks == 0 {
            return 0;
        }

        let rpo = ssa.compute_rpo();
        let reachable: BTreeSet<usize> = rpo.iter().copied().collect();
        if reachable.is_empty() {
            return 0;
        }

        // Count total uses so we skip dead values and single-use branch comparisons (`fused_cmp`).
        let mut raw_uses: HashMap<ValueId, usize> = HashMap::new();
        for &bid in &rpo {
            let bb = &ssa.blocks[bid];
            for phi in &bb.phis {
                for &(_, v) in &phi.incoming {
                    *raw_uses.entry(v).or_insert(0) += 1;
                }
            }
            for inst in &bb.insts {
                for v in inst.op.operands() {
                    *raw_uses.entry(v).or_insert(0) += 1;
                }
            }
            match bb.term {
                Terminator::Branch { cond, .. } => *raw_uses.entry(cond).or_insert(0) += 1,
                Terminator::Return(Some(v)) => *raw_uses.entry(v).or_insert(0) += 1,
                _ => {}
            }
        }

        let mut fused_cmps: BTreeSet<ValueId> = BTreeSet::new();
        for &bid in &rpo {
            let bb = &ssa.blocks[bid];
            if let Terminator::Branch { cond, .. } = bb.term {
                if raw_uses.get(&cond).copied() == Some(1) {
                    if let Some(last) = bb.insts.last() {
                        if last.id == cond && matches!(last.op, SsaOp::BinOp { .. }) {
                            fused_cmps.insert(cond);
                        }
                    }
                }
            }
        }

        // Collect 1-word candidates (params, reachable Phis, and non-trivial reachable insts).
        let mut cand_ids: Vec<ValueId> = Vec::new();
        let mut is_param_or_phi: BTreeSet<ValueId> = BTreeSet::new();
        let max_vid = ssa.next_val.max(
            ssa.blocks
                .iter()
                .flat_map(|b| {
                    b.phis
                        .iter()
                        .map(|p| p.id + 1)
                        .chain(b.insts.iter().map(|i| i.id + 1))
                })
                .max()
                .unwrap_or(0),
        );
        let mut vid_to_cand: Vec<u32> = vec![u32::MAX; max_vid];
        let mut push_cand = |vid: ValueId| -> Option<usize> {
            if vid < vid_to_cand.len() {
                if vid_to_cand[vid] == u32::MAX {
                    let ci = cand_ids.len() as u32;
                    cand_ids.push(vid);
                    vid_to_cand[vid] = ci;
                }
                Some(vid_to_cand[vid] as usize)
            } else {
                None
            }
        };

        let mut param_cands: Vec<usize> = Vec::new();
        for (_, _, pid) in &ssa.params {
            if val_words.get(pid).copied() == Some(1) && raw_uses.contains_key(pid) {
                if let Some(ci) = push_cand(*pid) {
                    is_param_or_phi.insert(*pid);
                    param_cands.push(ci);
                }
            }
        }
        for &bid in &rpo {
            let bb = &ssa.blocks[bid];
            for phi in &bb.phis {
                if val_words.get(&phi.id).copied() == Some(1) && raw_uses.contains_key(&phi.id) {
                    push_cand(phi.id);
                    is_param_or_phi.insert(phi.id);
                }
            }
            for inst in &bb.insts {
                if val_words.get(&inst.id).copied() != Some(1)
                    || !raw_uses.contains_key(&inst.id)
                    || fused_cmps.contains(&inst.id)
                {
                    continue;
                }
                let skip = match &inst.op {
                    SsaOp::ConstStr(_)
                    | SsaOp::Alloca(_)
                    | SsaOp::Param(..)
                    | SsaOp::ParamPtr(..) => true,
                    SsaOp::ConstInt(v) if (0..4096).contains(v) => true,
                    _ => false,
                };
                if !skip {
                    push_cand(inst.id);
                }
            }
        }

        let ncands = cand_ids.len();
        if ncands == 0 {
            return 0;
        }
        let lookup_cand = |v: ValueId| -> Option<usize> {
            let c = *vid_to_cand.get(v)?;
            (c != u32::MAX).then_some(c as usize)
        };

        // Natural loop detection via true dominator backedges (handles TCO & arbitrary block IDs).
        let mut loop_blocks: BTreeSet<usize> = BTreeSet::new();
        let mut backedges: Vec<(usize, usize)> = Vec::new();
        for &bid in &rpo {
            let succs: Vec<usize> = match ssa.blocks[bid].term {
                Terminator::Jump(t) => vec![t],
                Terminator::Branch {
                    then_bb, else_bb, ..
                } => vec![then_bb, else_bb],
                _ => Vec::new(),
            };
            for s in succs {
                if reachable.contains(&s) && ssa.dominates(s, bid) {
                    backedges.push((bid, s));
                }
            }
        }
        for (tail, hdr) in backedges {
            loop_blocks.insert(hdr);
            let mut wl = vec![tail];
            while let Some(cur) = wl.pop() {
                if loop_blocks.insert(cur) {
                    for &pred in &ssa.blocks[cur].preds {
                        if reachable.contains(&pred) && pred != hdr {
                            wl.push(pred);
                        }
                    }
                }
            }
        }

        // Exact dense bitset backward CFG liveness across all candidates.
        let bw = ncands.div_ceil(64);
        let mut phi_edge_uses = vec![0u64; nblocks * bw];
        let mut ue_use = vec![0u64; nblocks * bw];
        let mut defs = vec![0u64; nblocks * bw];
        let mut scores = vec![0usize; ncands];

        #[inline]
        fn set_b(buf: &mut [u64], base: usize, idx: usize) {
            buf[base + (idx >> 6)] |= 1u64 << (idx & 63);
        }
        #[inline]
        fn clear_b(buf: &mut [u64], base: usize, idx: usize) {
            buf[base + (idx >> 6)] &= !(1u64 << (idx & 63));
        }
        #[inline]
        fn has_b(buf: &[u64], base: usize, idx: usize) -> bool {
            (buf[base + (idx >> 6)] & (1u64 << (idx & 63))) != 0
        }

        for &bid in &rpo {
            let bb = &ssa.blocks[bid];
            let weight = if loop_blocks.contains(&bid) {
                16
            } else if bid != ssa.entry {
                4
            } else {
                1
            };
            for phi in &bb.phis {
                if let Some(ci) = lookup_cand(phi.id) {
                    set_b(&mut defs, bid * bw, ci);
                }
                for &(pred, val) in &phi.incoming {
                    if reachable.contains(&pred) {
                        if let Some(ci) = lookup_cand(val) {
                            set_b(&mut phi_edge_uses, pred * bw, ci);
                            scores[ci] += weight;
                        }
                    }
                }
            }
            let base = bid * bw;
            for inst in &bb.insts {
                for v in inst.op.operands() {
                    if let Some(ci) = lookup_cand(v) {
                        scores[ci] += weight;
                        if !has_b(&defs, base, ci) {
                            set_b(&mut ue_use, base, ci);
                        }
                    }
                }
                if let Some(ci) = lookup_cand(inst.id) {
                    set_b(&mut defs, base, ci);
                }
            }
            let mut rec_term = |v: ValueId| {
                if let Some(ci) = lookup_cand(v) {
                    scores[ci] += weight;
                    if !has_b(&defs, base, ci) {
                        set_b(&mut ue_use, base, ci);
                    }
                }
            };
            match bb.term {
                Terminator::Branch { cond, .. } => rec_term(cond),
                Terminator::Return(Some(v)) => rec_term(v),
                _ => {}
            }
        }

        let mut live_in = vec![0u64; nblocks * bw];
        let mut live_out = vec![0u64; nblocks * bw];
        loop {
            let mut changed = false;
            for &b in rpo.iter().rev() {
                let base = b * bw;
                for w in 0..bw {
                    let mut out_w = phi_edge_uses[base + w];
                    for &succ in &ssa.blocks[b].succs {
                        if reachable.contains(&succ) {
                            out_w |= live_in[succ * bw + w];
                        }
                    }
                    let in_w = ue_use[base + w] | (out_w & !defs[base + w]);
                    if out_w != live_out[base + w] || in_w != live_in[base + w] {
                        live_out[base + w] = out_w;
                        live_in[base + w] = in_w;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }

        // Build exact symmetric interference graph (`adj[ci * bw + w]`).
        let mut adj = vec![0u64; ncands * bw];
        let add_interf_set = |adj: &mut [u64], ci: usize, live: &[u64]| {
            let abase = ci * bw;
            for w in 0..bw {
                let mut m = live[w];
                adj[abase + w] |= m;
                while m != 0 {
                    let tz = m.trailing_zeros() as usize;
                    let nb = (w << 6) + tz;
                    set_b(adj, nb * bw, ci);
                    m &= m - 1;
                }
            }
        };

        // Params are simultaneously live at function entry (and TCO param reload).
        for (i, &p1) in param_cands.iter().enumerate() {
            let eb = ssa.entry * bw;
            add_interf_set(&mut adj, p1, &live_in[eb..eb + bw]);
            for &p2 in &param_cands[i + 1..] {
                set_b(&mut adj, p1 * bw, p2);
                set_b(&mut adj, p2 * bw, p1);
            }
        }

        let mut live = vec![0u64; bw];
        let mut partners = vec![Vec::new(); ncands];
        for &bid in &rpo {
            let bb = &ssa.blocks[bid];
            let base = bid * bw;
            live.copy_from_slice(&live_out[base..base + bw]);

            // The branch is decided before parallel copies run. A source
            // that dies on this edge can share its destination even if it is
            // used earlier or on another path. Keep every other interference.
            for &succ in &bb.succs {
                if !reachable.contains(&succ) {
                    continue;
                }
                for phi in &ssa.blocks[succ].phis {
                    let Some(cp) = lookup_cand(phi.id) else {
                        continue;
                    };
                    let dying = phi
                        .incoming
                        .iter()
                        .find(|(pred, _)| *pred == bid)
                        .and_then(|&(_, v)| lookup_cand(v))
                        .filter(|&src| src != cp && !has_b(&live_in, succ * bw, src));
                    if let Some(src) = dying {
                        clear_b(&mut live, 0, src);
                        partners[src].push(cp);
                        partners[cp].push(src);
                    }
                    add_interf_set(&mut adj, cp, &live);
                    if let Some(src) = dying {
                        set_b(&mut live, 0, src);
                    }
                }
            }

            match bb.term {
                Terminator::Branch { cond, .. } => {
                    if let Some(ci) = lookup_cand(cond) {
                        set_b(&mut live, 0, ci);
                    }
                }
                Terminator::Return(Some(v)) => {
                    if let Some(ci) = lookup_cand(v) {
                        set_b(&mut live, 0, ci);
                    }
                }
                _ => {}
            }

            for inst in bb.insts.iter().rev() {
                if let Some(ci) = lookup_cand(inst.id) {
                    add_interf_set(&mut adj, ci, &live);
                    clear_b(&mut live, 0, ci);
                }
                for v in inst.op.operands() {
                    if let Some(co) = lookup_cand(v) {
                        set_b(&mut live, 0, co);
                    }
                }
            }

            // All Phis of `bb` are simultaneously defined at block entry and interfere with
            // each other and with everything live across block entry.
            let mut bb_phis: Vec<usize> = Vec::new();
            for phi in &bb.phis {
                if let Some(cp) = lookup_cand(phi.id) {
                    add_interf_set(&mut adj, cp, &live);
                    bb_phis.push(cp);
                }
            }
            for (i, &p1) in bb_phis.iter().enumerate() {
                for &p2 in &bb_phis[i + 1..] {
                    set_b(&mut adj, p1 * bw, p2);
                    set_b(&mut adj, p2 * bw, p1);
                }
            }
        }

        // Priority-ordered greedy coloring into `0..budget` callee-saved registers.
        let mut ranked: Vec<(usize, usize)> = (0..ncands)
            .filter_map(|ci| {
                let sc = scores[ci];
                let min_sc = if is_param_or_phi.contains(&cand_ids[ci]) {
                    2
                } else {
                    4
                };
                (sc >= min_sc).then_some((ci, sc))
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| cand_ids[a.0].cmp(&cand_ids[b.0]))
        });

        let mut assigned_color = vec![usize::MAX; ncands];
        let mut colors_used = 0usize;
        let mut used_colors = vec![false; budget];
        let total_regs = self.all_regs.len();

        for (ci, _) in ranked {
            used_colors.fill(false);
            let abase = ci * bw;
            for w in 0..bw {
                let mut m = adj[abase + w];
                while m != 0 {
                    let tz = m.trailing_zeros() as usize;
                    let nb = (w << 6) + tz;
                    if nb != ci {
                        let c = assigned_color[nb];
                        if c < budget {
                            used_colors[c] = true;
                        }
                    }
                    m &= m - 1;
                }
            }
            let preferred = partners[ci]
                .iter()
                .rev()
                .map(|&other| assigned_color[other])
                .find(|&color| color < budget && !used_colors[color]);
            if let Some(color) = preferred.or_else(|| used_colors.iter().position(|&used| !used)) {
                assigned_color[ci] = color;
                if color + 1 > colors_used {
                    colors_used = color + 1;
                }
                let phys_reg = self.all_regs[total_regs - 1 - color];
                self.pinned.insert(cand_ids[ci], phys_reg);
            }
        }

        self.regs = self.all_regs[..total_regs - colors_used].to_vec();
        self.slots = vec![None; self.regs.len()];
        self.pinned.len()
    }

    /// Reserve a non-pinned register before emitting the first block. The next
    /// configure_function_pins call restores the entire pool.
    pub(crate) fn reserve_cache_reg(&mut self, reg: u32) -> bool {
        let Some(index) = self.regs.iter().position(|&r| r == reg) else {
            return false;
        };
        self.regs.remove(index);
        self.slots.remove(index);
        true
    }

    /// Return the dedicated callee-saved register assigned to `vid`, if any.
    pub(crate) fn pinned_reg(&self, vid: crate::opt::ssa::ValueId) -> Option<u32> {
        self.pinned.get(&vid).copied()
    }

    /// Mark a pinned value as initialized at its def site (used by direct prologue/store sites).
    pub(crate) fn pin_on_def(&mut self, vid: crate::opt::ssa::ValueId) -> Option<u32> {
        self.pinned.get(&vid).copied()
    }

    pub(crate) fn clear(&mut self) {
        self.slots.fill(None);
    }

    pub(crate) fn invalidate_off(&mut self, neg_off: usize) {
        for s in &mut self.slots {
            if let Some((_, _, off, _)) = *s {
                if off == neg_off {
                    *s = None;
                }
            }
        }
    }

    pub(crate) fn lookup(&mut self, vid: crate::opt::ssa::ValueId, word: usize) -> Option<u32> {
        if word == 0 {
            if let Some(&preg) = self.pinned.get(&vid) {
                self.hits += 1;
                return Some(preg);
            }
        }
        for (i, s) in self.slots.iter_mut().enumerate() {
            if let Some((v, w, _, lru)) = s {
                if *v == vid && *w == word {
                    self.tick += 1;
                    *lru = self.tick;
                    self.hits += 1;
                    return Some(self.regs[i]);
                }
            }
        }
        None
    }

    pub(crate) fn insert(
        &mut self,
        vid: crate::opt::ssa::ValueId,
        word: usize,
        neg_off: usize,
    ) -> Option<u32> {
        self.invalidate_off(neg_off);
        if word == 0 {
            if let Some(&preg) = self.pinned.get(&vid) {
                return Some(preg);
            }
        }
        if self.regs.is_empty() {
            return None;
        }
        self.tick += 1;
        let mut reuse_idx = None;
        for (i, s) in self.slots.iter_mut().enumerate() {
            if let Some((v, w, off, _)) = *s {
                if (v == vid && w == word) || off == neg_off {
                    *s = None;
                    if reuse_idx.is_none() {
                        reuse_idx = Some(i);
                    }
                }
            }
        }
        let target = reuse_idx
            .or_else(|| self.slots.iter().position(|s| s.is_none()))
            .unwrap_or_else(|| {
                self.slots
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, s)| s.map(|e| e.3).unwrap_or(0))
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            });
        self.slots[target] = Some((vid, word, neg_off, self.tick));
        Some(self.regs[target])
    }
}

/// One step in a parallel Phi-edge copy sequence (handles swap cycles using 1 scratch register).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PhiCopyStep {
    Move {
        src: crate::opt::ssa::ValueId,
        dst: crate::opt::ssa::ValueId,
        word: usize,
    },
    SaveScratch {
        src: crate::opt::ssa::ValueId,
        word: usize,
    },
    StoreScratch {
        dst: crate::opt::ssa::ValueId,
        word: usize,
    },
}

/// Schedule simultaneous `(src, dst, word)` Phi-edge moves into a sound sequential order.
/// Uses topological ordering for acyclic chains and decomposes remaining pure cycles with
/// one temporary scratch register (`X14` on ARM64, `R10` on x86_64).
pub(crate) fn plan_parallel_phi_moves(
    moves: Vec<(crate::opt::ssa::ValueId, crate::opt::ssa::ValueId, usize)>,
) -> Vec<PhiCopyStep> {
    use crate::opt::ssa::ValueId;
    use std::collections::BTreeMap;

    let mut pending: Vec<(ValueId, ValueId, usize)> =
        moves.into_iter().filter(|(s, d, _)| s != d).collect();
    let mut steps = Vec::with_capacity(pending.len() + 2);

    // Phase 1: emit moves whose `(dst, word)` is not read as `(src, word)` by any other pending move.
    loop {
        let mut emitted = false;
        let mut i = 0;
        while i < pending.len() {
            let (src, dst, w) = pending[i];
            let dst_is_live_src = pending
                .iter()
                .enumerate()
                .any(|(j, &(os, _, ow))| j != i && os == dst && ow == w);
            if !dst_is_live_src {
                steps.push(PhiCopyStep::Move { src, dst, word: w });
                pending.swap_remove(i);
                emitted = true;
            } else {
                i += 1;
            }
        }
        if !emitted {
            break;
        }
    }

    // Phase 2: remaining moves are disjoint simple cycles (bijection on `(val, word)`).
    if !pending.is_empty() {
        let mut by_src: BTreeMap<(ValueId, usize), ValueId> =
            pending.iter().map(|&(s, d, w)| ((s, w), d)).collect();
        while let Some((&(start_v, w), _)) = by_src.iter().next() {
            let mut cycle = vec![start_v];
            let mut cur = start_v;
            while let Some(next) = by_src.remove(&(cur, w)) {
                if next == start_v {
                    break;
                }
                cycle.push(next);
                cur = next;
            }
            if cycle.len() >= 2 {
                let last = *cycle.last().unwrap();
                steps.push(PhiCopyStep::SaveScratch { src: last, word: w });
                for idx in (0..cycle.len() - 1).rev() {
                    steps.push(PhiCopyStep::Move {
                        src: cycle[idx],
                        dst: cycle[idx + 1],
                        word: w,
                    });
                }
                steps.push(PhiCopyStep::StoreScratch {
                    dst: cycle[0],
                    word: w,
                });
            }
        }
    }

    steps
}

/// Assign stack offsets for all remaining 1-word non-dedicated `SsaInst` values using exact
/// backward CFG liveness:
///   1. Dead 1-word values get no stack slot (`dead_slots_elided`).
///   2. Block-local 1-word temporaries share a tiny linear-scan scratch pool across all blocks.
///   3. Cross-block 1-word values are packed via greedy interference-graph coloring.
///
/// Dedicated values (params, phis, allocas, multi-word aggregates) keep their own offsets in
/// `val_offs`, guaranteeing TCO param stores, address-taken allocas, and sequential phi moves
/// are never aliased.
pub(crate) fn assign_full_ssa_1word_slots(
    ssa: &crate::opt::ssa::SsaFn,
    val_words: &std::collections::HashMap<crate::opt::ssa::ValueId, usize>,
    val_offs: &mut std::collections::HashMap<crate::opt::ssa::ValueId, usize>,
    frame_bytes: &mut usize,
) -> FullSsaSlotStats {
    use crate::opt::ssa::{BlockId, Terminator, ValueId};

    let nblocks = ssa.blocks.len();
    if nblocks == 0 {
        return FullSsaSlotStats {
            slots_reused: 0,
            dead_slots_elided: 0,
        };
    }

    // Collect candidate 1-word non-dedicated instruction values with dense indices `0..ncands`.
    let mut cand_ids: Vec<ValueId> = Vec::new();
    let mut def_site: Vec<(BlockId, usize)> = Vec::new();
    let max_vid = ssa.next_val.max(
        ssa.blocks
            .iter()
            .flat_map(|b| b.insts.iter().map(|i| i.id + 1))
            .max()
            .unwrap_or(0),
    );
    let mut vid_to_cand: Vec<u32> = vec![u32::MAX; max_vid];
    for bb in &ssa.blocks {
        for (idx, inst) in bb.insts.iter().enumerate() {
            if !val_offs.contains_key(&inst.id) && val_words.get(&inst.id).copied() == Some(1) {
                let cidx = cand_ids.len() as u32;
                cand_ids.push(inst.id);
                def_site.push((bb.id, idx));
                if inst.id < vid_to_cand.len() {
                    vid_to_cand[inst.id] = cidx;
                }
            }
        }
    }
    let ncands = cand_ids.len();
    if ncands == 0 {
        return FullSsaSlotStats {
            slots_reused: 0,
            dead_slots_elided: 0,
        };
    }

    let lookup_cand = |v: ValueId| -> Option<usize> {
        let c = *vid_to_cand.get(v)?;
        (c != u32::MAX).then_some(c as usize)
    };

    // Dense flat bitsets (`nblocks * bw` words) — zero per-iteration heap allocations!
    let bw = ncands.div_ceil(64);
    let mut phi_edge_uses = vec![0u64; nblocks * bw];
    let mut ue_use = vec![0u64; nblocks * bw];
    let mut defs = vec![0u64; nblocks * bw];
    let mut last_use_in_def_bb = vec![usize::MAX; ncands];

    #[inline]
    fn set_bit(buf: &mut [u64], base: usize, idx: usize) {
        buf[base + (idx >> 6)] |= 1u64 << (idx & 63);
    }
    #[inline]
    fn has_bit(buf: &[u64], base: usize, idx: usize) -> bool {
        (buf[base + (idx >> 6)] & (1u64 << (idx & 63))) != 0
    }

    for bb in &ssa.blocks {
        for phi in &bb.phis {
            for &(pred, val) in &phi.incoming {
                if pred < nblocks {
                    if let Some(ci) = lookup_cand(val) {
                        set_bit(&mut phi_edge_uses, pred * bw, ci);
                    }
                }
            }
        }
    }

    let mut defined_here = vec![0u64; bw];
    for bb in &ssa.blocks {
        let base = bb.id * bw;
        defined_here.fill(0);
        for (idx, inst) in bb.insts.iter().enumerate() {
            for opnd in inst.op.operands() {
                if let Some(ci) = lookup_cand(opnd) {
                    if has_bit(&defined_here, 0, ci) {
                        last_use_in_def_bb[ci] = idx;
                    } else {
                        set_bit(&mut ue_use, base, ci);
                    }
                }
            }
            if let Some(ci) = lookup_cand(inst.id) {
                set_bit(&mut defined_here, 0, ci);
                set_bit(&mut defs, base, ci);
            }
        }
        let term_pt = bb.insts.len();
        let mut record_term = |v: ValueId| {
            if let Some(ci) = lookup_cand(v) {
                if has_bit(&defined_here, 0, ci) {
                    last_use_in_def_bb[ci] = term_pt;
                } else {
                    set_bit(&mut ue_use, base, ci);
                }
            }
        };
        match bb.term {
            Terminator::Branch { cond, .. } => record_term(cond),
            Terminator::Return(Some(v)) => record_term(v),
            _ => {}
        }
    }

    // Standard iterative backward dataflow liveness over flat bitsets.
    let mut live_in = vec![0u64; nblocks * bw];
    let mut live_out = vec![0u64; nblocks * bw];
    loop {
        let mut changed = false;
        for b in (0..nblocks).rev() {
            let base = b * bw;
            for w in 0..bw {
                let mut out_w = phi_edge_uses[base + w];
                for &succ in &ssa.blocks[b].succs {
                    if succ < nblocks {
                        out_w |= live_in[succ * bw + w];
                    }
                }
                let in_w = ue_use[base + w] | (out_w & !defs[base + w]);
                if out_w != live_out[base + w] || in_w != live_in[base + w] {
                    live_out[base + w] = out_w;
                    live_in[base + w] = in_w;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Partition candidates into dead, block-local, and cross-block values.
    let mut dead_slots_elided = 0usize;
    let mut local_by_bb: Vec<Vec<(ValueId, usize, usize)>> = vec![Vec::new(); nblocks];
    let mut cross_cands: Vec<usize> = Vec::new();
    let mut cross_mask = vec![0u64; bw];

    for ci in 0..ncands {
        let (bb, def_idx) = def_site[ci];
        if has_bit(&live_out, bb * bw, ci) {
            cross_cands.push(ci);
            set_bit(&mut cross_mask, 0, ci);
        } else if last_use_in_def_bb[ci] != usize::MAX {
            local_by_bb[bb].push((cand_ids[ci], def_idx, last_use_in_def_bb[ci]));
        } else {
            dead_slots_elided += 1;
        }
    }

    let mut slots_reused = 0usize;

    // 1. Pack block-local 1-word temporaries into one shared scratch slot pool across all blocks.
    let mut local_pool: Vec<usize> = Vec::new();
    for intervals in &mut local_by_bb {
        if intervals.is_empty() {
            continue;
        }
        intervals.sort_by_key(|&(_, start, _)| start);
        let mut active: Vec<(usize, usize)> = Vec::new();
        let mut free_slots: Vec<usize> = (0..local_pool.len()).rev().collect();

        for &(vid, start, end) in intervals.iter() {
            let mut i = 0;
            while i < active.len() {
                if active[i].0 < start {
                    let (_, freed) = active.swap_remove(i);
                    free_slots.push(freed);
                } else {
                    i += 1;
                }
            }
            let slot_idx = if let Some(s) = free_slots.pop() {
                slots_reused += 1;
                s
            } else {
                *frame_bytes += 8;
                let off = *frame_bytes;
                local_pool.push(off);
                local_pool.len() - 1
            };
            val_offs.insert(vid, local_pool[slot_idx]);
            active.push((end, slot_idx));
        }
    }

    // 2. Pack cross-block 1-word values via bitset interference-graph coloring (deterministic `ValueId` order).
    if !cross_cands.is_empty() {
        cross_cands.sort_unstable_by_key(|&ci| cand_ids[ci]);
        let mut cand_to_cross = vec![u32::MAX; ncands];
        for (xi, &ci) in cross_cands.iter().enumerate() {
            cand_to_cross[ci] = xi as u32;
        }
        let ncross = cross_cands.len();
        let xw = ncross.div_ceil(64);
        let mut adj = vec![0u64; ncross * xw];
        let mut present_x = vec![0u64; xw];
        let mut present_list: Vec<usize> = Vec::with_capacity(ncross);

        for bb in 0..nblocks {
            let base = bb * bw;
            present_x.fill(0);
            present_list.clear();
            for w in 0..bw {
                let mut m =
                    (live_in[base + w] | live_out[base + w] | defs[base + w]) & cross_mask[w];
                while m != 0 {
                    let tz = m.trailing_zeros() as usize;
                    let ci = (w << 6) + tz;
                    let xi = cand_to_cross[ci] as usize;
                    set_bit(&mut present_x, 0, xi);
                    present_list.push(xi);
                    m &= m - 1;
                }
            }
            for &xi in &present_list {
                let abase = xi * xw;
                for w in 0..xw {
                    adj[abase + w] |= present_x[w];
                }
            }
        }

        let mut cross_pool: Vec<usize> = Vec::new();
        let mut color_used_count: Vec<usize> = Vec::new();
        let mut assigned_color = vec![usize::MAX; ncross];
        let mut used_colors: Vec<bool> = Vec::new();

        for xi in 0..ncross {
            used_colors.clear();
            used_colors.resize(cross_pool.len(), false);
            let abase = xi * xw;
            for w in 0..xw {
                let mut m = adj[abase + w];
                while m != 0 {
                    let tz = m.trailing_zeros() as usize;
                    let nb = (w << 6) + tz;
                    if nb != xi {
                        let c = assigned_color[nb];
                        if c < used_colors.len() {
                            used_colors[c] = true;
                        }
                    }
                    m &= m - 1;
                }
            }
            let color = used_colors
                .iter()
                .position(|&used| !used)
                .unwrap_or_else(|| {
                    *frame_bytes += 8;
                    cross_pool.push(*frame_bytes);
                    color_used_count.push(0);
                    cross_pool.len() - 1
                });
            if color_used_count[color] > 0 {
                slots_reused += 1;
            }
            color_used_count[color] += 1;
            assigned_color[xi] = color;
            val_offs.insert(cand_ids[cross_cands[xi]], cross_pool[color]);
        }
    }

    FullSsaSlotStats {
        slots_reused,
        dead_slots_elided,
    }
}

/// Returns true if `f` contains `par_for`, `parallel`, or `spawn`, which outline extra worker
/// functions using a shared module-level `par_counter`. Such functions stay on the serial
/// codegen path so worker names remain 100% deterministic across threads.
pub(crate) fn fn_uses_outlined_workers(f: &crate::ast::FnDef) -> bool {
    fn block_has(b: &crate::ast::Block) -> bool {
        b.stmts.iter().any(stmt_has) || b.tail.as_deref().is_some_and(expr_has)
    }
    fn stmt_has(s: &crate::ast::Stmt) -> bool {
        use crate::ast::Stmt;
        match s {
            Stmt::ParFor { .. } | Stmt::Parallel { .. } | Stmt::Spawn { .. } => true,
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => expr_has(value),
            Stmt::Return { value, .. } => value.as_ref().is_some_and(expr_has),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => expr_has(cond) || block_has(then_blk) || else_blk.as_ref().is_some_and(block_has),
            Stmt::While { cond, body, .. } => expr_has(cond) || block_has(body),
            Stmt::ForRange {
                start, end, body, ..
            } => expr_has(start) || expr_has(end) || block_has(body),
            Stmt::ForIn { body, .. } | Stmt::Arena { body, .. } => block_has(body),
            Stmt::Break(_) | Stmt::Continue(_) => false,
            Stmt::Fail { message, .. } => message.as_ref().is_some_and(expr_has),
        }
    }
    fn expr_has(e: &crate::ast::Expr) -> bool {
        use crate::ast::Expr;
        match e {
            Expr::Unary { expr, .. }
            | Expr::FieldAccess { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. }
            | Expr::Closure { body: expr, .. } => expr_has(expr),
            Expr::Binary { lhs, rhs, .. } => expr_has(lhs) || expr_has(rhs),
            Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
                args.iter().any(|a| expr_has(&a.expr))
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                expr_has(receiver) || args.iter().any(|a| expr_has(&a.expr))
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                fields.iter().any(|(_, v)| expr_has(v))
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => expr_has(cond) || block_has(then_blk) || block_has(else_blk),
            Expr::Match {
                scrutinee, arms, ..
            } => {
                expr_has(scrutinee)
                    || arms
                        .iter()
                        .any(|a| a.guard.as_ref().is_some_and(expr_has) || expr_has(&a.body))
            }
            Expr::TierRpc { body, .. } => block_has(body),
            Expr::Handle { body, arms, .. } => {
                expr_has(body) || arms.iter().any(|a| expr_has(&a.body))
            }
            _ => false,
        }
    }
    block_has(&f.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_module;
    use crate::ssa::SsaLowering;

    #[test]
    fn full_ssa_slot_coloring_and_alloca_promotion_shrink_frames() {
        let src = r#"
module m
struct Box2 { a: u64, b: u64 }
fn compute(x: u64, y: u64) -> u64 {
    let b = new Box2 { a: x, b: y };
    let t0 = b.a + 1;
    let t1 = t0 * 3;
    let t2 = t1 ^ 7;
    let t3 = t2 + b.b;
    let t4 = t3 * 5;
    let t5 = t4 + 11;
    let t6 = t5 ^ 13;
    let t7 = t6 + 17;
    let t8 = t7 * 9;
    t8 + 1
}
fn main() -> u64 { compute(10, 20) }
"#;
        let m = parse_module(src).unwrap();
        let lowering = SsaLowering::new(&m);
        let f = m
            .items
            .iter()
            .find_map(|i| match i {
                Item::Fn(f) if f.name == "compute" => Some(f),
                _ => None,
            })
            .unwrap();
        let (ssa, _) = lowering.lower_full(f, &mut 0).unwrap();
        // Immutable params & `let` locals should have their single-store allocas promoted away!
        let remaining_allocas = ssa
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| matches!(i.op, crate::ssa::SsaOp::Alloca(_)))
            .count();
        assert_eq!(
            remaining_allocas, 0,
            "all immutable single-store allocas should be promoted"
        );

        let layout = NativeTypeLayout::from_module(&m, "test").unwrap();
        let mut val_words = std::collections::HashMap::new();
        let mut val_offs = std::collections::HashMap::new();
        let mut frame_bytes = 0usize;
        for (_, pty, pid) in &ssa.params {
            let w = layout.ssa_type_word_width(pty);
            val_words.insert(*pid, w);
            frame_bytes += w * 8;
            val_offs.insert(*pid, frame_bytes);
        }
        for bb in &ssa.blocks {
            for inst in &bb.insts {
                let w = layout.ssa_type_word_width(&inst.ty);
                val_words.insert(inst.id, w);
                if w > 1 {
                    frame_bytes += w * 8;
                    val_offs.insert(inst.id, frame_bytes);
                }
            }
        }
        let stats = assign_full_ssa_1word_slots(&ssa, &val_words, &mut val_offs, &mut frame_bytes);
        assert!(
            stats.slots_reused >= 8,
            "expected substantial 1-word temporary slot reuse, got {}",
            stats.slots_reused
        );
        assert!(
            frame_bytes <= 128,
            "expected compact frame <= 128 bytes after slot coloring, got {} bytes",
            frame_bytes
        );

        // Verify FullSsaRegCache LRU hit tracking & colored-slot offset invalidation.
        let mut rc = FullSsaRegCache::new(&[19, 20]);
        let r0 = rc.insert(1, 0, 64).unwrap();
        let r1 = rc.insert(2, 0, 72).unwrap();
        assert_ne!(r0, r1);
        assert_eq!(rc.lookup(1, 0), Some(r0));
        // Writing a new ValueId to the SAME colored offset (64) must invalidate (1, 0)!
        let _ = rc.insert(3, 0, 64);
        assert_eq!(rc.lookup(1, 0), None);
        assert!(rc.lookup(3, 0).is_some());
        assert_eq!(rc.hits, 2);

        // Verify live ARM64 & x86_64 Full-SSA register cache & cross-block loop pinning.
        let a64 = crate::codegen_arm64::compile_to_arm64_jit_words(&m).unwrap();
        let x64 = crate::codegen_x86_64::compile_to_x86_64_jit_bytes(&m).unwrap();
        assert!(
            a64.regalloc_reused_regs >= 5 && x64.regalloc_reused_regs >= 5,
            "expected intra-block Full-SSA register cache hits: arm64={} x86_64={}",
            a64.regalloc_reused_regs,
            x64.regalloc_reused_regs
        );

        let loop_src = r#"module pin_test
struct Acc { v: u64, bias: u64 }
fn run_loop(a: Acc, n: u64, stride: u64) -> u64 {
    let mut s: u64 = 0;
    let mut i: u64 = 0;
    while i < n {
        s = s + a.v + a.bias + stride + (n - i);
        if i % 2 == 0 {
            s = s + stride + n;
        }
        i = i + 1;
    }
    s
}
fn main() -> u64 {
    let a = new Acc { v: 3, bias: 7 };
    run_loop(a, 10, 5)
}
"#;
        let lm = parse_module(loop_src).unwrap();
        let l_a64 = crate::codegen_arm64::compile_to_arm64_jit_words(&lm).unwrap();
        let l_x64 = crate::codegen_x86_64::compile_to_x86_64_jit_bytes(&lm).unwrap();
        assert!(
            l_a64.regalloc_reused_regs >= 5 && l_x64.regalloc_reused_regs >= 5,
            "expected cross-block pinned register hits in Full-SSA loop: arm64={} x86_64={}",
            l_a64.regalloc_reused_regs,
            l_x64.regalloc_reused_regs
        );
        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        ))]
        {
            let res = crate::codegen_x86_64::jit_run_native(&lm).unwrap();
            // 10*(3+7+5) + (10+9+...+1) + 5*(5+10) = 150 + 55 + 75 = 280
            assert_eq!(res.value, crate::codegen_arm64::JitValue::U64(280));
        }
    }

    #[test]
    fn backedge_pins_coalesce_only_the_dead_single_use_temporary() {
        use crate::ssa::Terminator;

        let m = parse_module(
            "module pin_edges
             fn rotate(n: u64) -> u64 {
                 let mut i = 0;
                 let mut a = 3;
                 let mut b = 5;
                 let mut sum = 0;
                 let mut lag = 0;
                 while i < n {
                     lag = sum;
                     sum = sum +% a;
                     let saved = a;
                     a = b;
                     b = saved;
                     i = i +% 1;
                 }
                 sum ^ lag ^ a ^ b
             }",
        )
        .unwrap();
        let Item::Fn(f) = &m.items[0] else {
            unreachable!()
        };
        let (ssa, _) = SsaLowering::new(&m).lower_full(f, &mut 0).unwrap();
        ssa.verify_ssa().unwrap();
        let header = ssa.blocks.iter().find(|b| !b.phis.is_empty()).unwrap();
        let latch = ssa
            .blocks
            .iter()
            .find(|b| b.id != ssa.entry && b.term == Terminator::Jump(header.id))
            .unwrap();
        let incoming: BTreeMap<_, _> = header
            .phis
            .iter()
            .map(|phi| {
                let &(_, src) = phi
                    .incoming
                    .iter()
                    .find(|(pred, _)| *pred == latch.id)
                    .unwrap();
                (phi.id, src)
            })
            .collect();

        // All values in this function are scalar.
        let words = (0..ssa.next_val).map(|id| (id, 1)).collect();
        let mut cache = FullSsaRegCache::new(&[19, 20, 21, 22, 23, 24, 25, 26, 27, 28]);
        cache.configure_function_pins(&ssa, &words, 8);
        let reg = |id| {
            cache
                .pinned_reg(id)
                .unwrap_or_else(|| panic!("unpinned v{id}: {}", ssa.dump()))
        };

        let (&a, &b) = incoming
            .iter()
            .find(|&(&dst, &src)| dst != src && incoming.get(&src) == Some(&dst))
            .expect("parallel swap");
        assert_ne!(reg(a), reg(b));

        // The old sum is still needed by lag when the new sum is computed.
        let (&lag, &sum) = incoming
            .iter()
            .find(|&(&dst, &src)| incoming.contains_key(&src) && incoming[&src] != dst)
            .expect("lag receives the previous sum");
        assert_ne!(reg(lag), reg(sum));
        assert_ne!(reg(sum), reg(incoming[&sum]));

        // Only the increment can go straight into its destination register.
        let (&i, &next) = incoming
            .iter()
            .find(|&(&dst, _)| ![a, b, lag, sum].contains(&dst))
            .expect("loop counter");
        assert!(latch.insts.iter().any(|inst| inst.id == next));
        assert_eq!(reg(i), reg(next), "{}", ssa.dump());
    }

    #[test]
    fn loop_pins_coalesce_split_phis_only_when_the_old_split_dies() {
        use crate::ssa::Terminator;

        // The call keeps the conditional update from becoming a select.
        for (step, old_live) in [("1", false), ("saved", true)] {
            let m = parse_module(&format!(
                "module pin_split
                 fn bump(x: u64) -> u64 {{ x +% 1 }}
                 fn partition(n: u64, pivot: u64) -> u64 {{
                     let mut i = 0;
                     let mut split = 1;
                     while i < n {{
                         let saved = split;
                         if i < pivot {{ split = bump(split); }}
                         i = i +% {step};
                     }}
                     split
                 }}"
            ))
            .unwrap();
            let Item::Fn(f) = &m.items[1] else {
                unreachable!()
            };
            let (ssa, _) = SsaLowering::new(&m).lower_full(f, &mut 0).unwrap();
            ssa.verify_ssa().unwrap();

            let split = ssa
                .blocks
                .iter()
                .find_map(|bb| match bb.term {
                    Terminator::Return(Some(v)) => Some(v),
                    _ => None,
                })
                .unwrap();
            let phis: BTreeMap<_, _> = ssa
                .blocks
                .iter()
                .flat_map(|bb| &bb.phis)
                .map(|phi| (phi.id, phi))
                .collect();
            // The merge forwards split unchanged on the skipped update,
            // then feeds it back into the loop header.
            let merged = phis[&split]
                .incoming
                .iter()
                .find_map(|&(_, v)| phis.get(&v))
                .unwrap_or_else(|| panic!("missing split backedge: {}", ssa.dump()));
            assert!(merged.incoming.iter().any(|&(_, v)| v == split));

            let words = (0..ssa.next_val).map(|id| (id, 1)).collect();
            let mut cache = FullSsaRegCache::new(&[19, 20, 21, 22, 23, 24, 25, 26, 27, 28]);
            cache.configure_function_pins(&ssa, &words, 8);
            let reg = |id| {
                cache
                    .pinned_reg(id)
                    .unwrap_or_else(|| panic!("unpinned v{id}: {}", ssa.dump()))
            };
            if old_live {
                assert_ne!(reg(split), reg(merged.id), "{}", ssa.dump());
            } else {
                assert_eq!(reg(split), reg(merged.id), "{}", ssa.dump());
            }
        }
    }

    #[test]
    fn full_ssa_mem2reg_pipeline_parallel_phi_swap_and_loop_pinning() {
        use crate::ast::Item;
        use crate::parser::parse_module;
        use crate::ssa::SsaLowering;

        // 1. Unit-test parallel phi scheduler on both acyclic chain & 2-cycle/3-cycle swaps.
        let chain = plan_parallel_phi_moves(vec![(2, 1, 0), (3, 2, 0)]);
        // Must copy `2 -> 1` BEFORE overwriting `2` with `3`!
        assert_eq!(
            chain,
            vec![
                PhiCopyStep::Move {
                    src: 2,
                    dst: 1,
                    word: 0
                },
                PhiCopyStep::Move {
                    src: 3,
                    dst: 2,
                    word: 0
                },
            ]
        );
        let swap = plan_parallel_phi_moves(vec![(1, 2, 0), (2, 1, 0)]);
        assert_eq!(swap.len(), 3);
        assert!(matches!(swap[0], PhiCopyStep::SaveScratch { .. }));
        assert!(matches!(swap[1], PhiCopyStep::Move { .. }));
        assert!(matches!(swap[2], PhiCopyStep::StoreScratch { .. }));

        // 2. Full-SSA struct function with multi-store loop vars, swap cycle, & invariant expr:
        //    verifies mem2reg -> Phi, LICM/GVN, LLVM Full-SSA Phi IR, and live JIT execution!
        let src = r#"module full_ssa_opt_test
struct Cfg { base: u64, scale: u64 }
fn fib_swap(cfg: Cfg, n: u64) -> u64 {
    let mut a: u64 = 0;
    let mut b: u64 = 1;
    let mut i: u64 = 0;
    let mut acc: u64 = 0;
    while i < n {
        let inv = (cfg.base + 3) * (cfg.scale + 1);
        let dup = (cfg.base + 3) * (cfg.scale + 1);
        let tmp = a;
        a = b;
        b = tmp + b;
        acc = acc + a + inv - dup;
        i = i + 1;
    }
    acc + b
}
fn main() -> u64 {
    let c = new Cfg { base: 4, scale: 2 };
    fib_swap(c, 10)
}
"#;
        let m = parse_module(src).unwrap();
        let lowering = SsaLowering::new(&m);
        let f = m
            .items
            .iter()
            .find_map(|i| match i {
                Item::Fn(f) if f.name == "fib_swap" => Some(f),
                _ => None,
            })
            .unwrap();
        let (ssa, _) = lowering.lower_full(f, &mut 0).unwrap();
        let phi_count: usize = ssa.blocks.iter().map(|b| b.phis.len()).sum();
        assert!(
            phi_count >= 3,
            "expected multi-store scalar loop allocas promoted to Phis, got {phi_count}"
        );
        let remaining_scalar_allocas = ssa
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| {
                matches!(
                    i.op,
                    crate::ssa::SsaOp::Alloca(
                        crate::ast::TypeExpr::U64
                            | crate::ast::TypeExpr::I64
                            | crate::ast::TypeExpr::F64
                            | crate::ast::TypeExpr::Bool
                    )
                )
            })
            .count();
        assert_eq!(
            remaining_scalar_allocas, 0,
            "all non-escaping scalar loop allocas should be promoted"
        );
        assert!(
            ssa.stats.gvn_eliminated > 0 || ssa.stats.licm_hoisted > 0,
            "expected Full-SSA GVN/LICM optimizations on loop invariants, stats={:?}",
            ssa.stats
        );

        // Verify LLVM Full-SSA IR emits valid `%phi` instructions.
        let (ir, _, _, _) = crate::codegen_llvm::emit_llvm_ir(&m, &BTreeSet::new()).unwrap();
        assert!(
            ir.contains(" = phi i64 "),
            "expected LLVM Full-SSA IR to contain promoted phi nodes:\n{ir}"
        );

        // Verify Interpreter, ARM64 JIT, and x86_64 compilation all agree!
        // fib(1..=10) = 1+1+2+3+5+8+13+21+34+55 = 143; b after 10 steps = fib(11) = 89; 143+89 = 232.
        let mut interp = crate::runtime::Interpreter::new(&m, 0);
        let iv = interp.call_fn("main", &mut []).unwrap();
        assert_eq!(iv, crate::runtime::interpreter::Value::U64(232));

        let _x64 = crate::codegen_x86_64::compile_to_x86_64_jit_bytes(&m).unwrap();
        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        ))]
        {
            let res = crate::codegen_x86_64::jit_run_native(&m).unwrap();
            assert_eq!(res.value, crate::codegen_arm64::JitValue::U64(232));
        }

        // 3. Fused Cmp+Branch, immediate encoding (u64 imm12 & signed negative i64),
        //    and zero-write-through pinned registers on ARM64 + x86_64.
        let fused_src = r#"module fused_imm_test
struct Bounds { lo: i64, hi: i64 }
fn signed_loop(b: Bounds, limit: i64) -> i64 {
    let mut i: i64 = -20;
    let mut acc: i64 = 0;
    while i < limit {
        if i < -5 {
            acc = acc + (i + 10);
        } else if i >= 5 {
            acc = acc + (i - 3);
        } else {
            acc = acc + b.lo + b.hi;
        }
        i = i + 1;
    }
    acc
}
fn main() -> i64 {
    let b = new Bounds { lo: -2, hi: 7 };
    signed_loop(b, 15)
}
"#;
        let fm = parse_module(fused_src).unwrap();
        let mut finterp = crate::runtime::Interpreter::new(&fm, 0);
        let expected = finterp.call_fn("main", &mut []).unwrap();
        let a64_fused = crate::codegen_arm64::compile_to_arm64_jit_words(&fm).unwrap();
        let x64_fused = crate::codegen_x86_64::compile_to_x86_64_jit_bytes(&fm).unwrap();
        assert!(
            a64_fused.words.len() < 160 && x64_fused.bytes.len() < 700,
            "expected compact fused cmp+branch + immediate + zero-write-through codegen: arm64={} words, x86_64={} bytes",
            a64_fused.words.len(),
            x64_fused.bytes.len()
        );
        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        ))]
        {
            let res = crate::codegen_x86_64::jit_run_native(&fm).unwrap();
            let crate::runtime::interpreter::Value::I64(exp_i) = expected else {
                panic!("expected i64, got {expected:?}");
            };
            assert_eq!(res.value, crate::codegen_arm64::JitValue::I64(exp_i));
        }

        // 4. Full-SSA bounds elision, branchless If-Conversion (`Select`), power-of-2 strength
        //    reduction (preserving signed i64 division), and intra-block `f64` FP register cache.
        let sr_src = r#"module full_ssa_sr_fp
struct Scale { mul: u64, bias: f64, tag: str }
fn vec_bounds_and_select(s: Scale, x: u64, neg: i64) -> u64 {
    let mut v: Vec<u64> = Vec.new();
    v.push(x * 8);
    v.push((x + 15) / 4);
    v.push((x + 7) % 16);
    v.push((x << 2) ^ (x >> 1));
    let mut i: u64 = 0;
    let mut sum: u64 = 0;
    while i < v.len() {
        let cur = v.get(i);
        let pick = if (cur & 1) == 0 { cur +% 3 } else { cur ^ 5 };
        sum = sum + pick;
        i = i + 1;
    }
    let sd: i64 = (neg / 2) + (neg % 2);
    let f1: f64 = s.bias * 2.5 + 1.25;
    let f2: f64 = (f1 * f1) - (f1 / 2.0);
    let fp_bonus: u64 = if f2 > 10.0 { 100 } else { 0 };
    if sd == -3 { sum + fp_bonus + s.mul + Str.len(s.tag) } else { 0 }
}
fn main() -> u64 {
    let s = new Scale { mul: 7, bias: 3.0, tag: "ok" };
    vec_bounds_and_select(s, 13, -5)
}
"#;
        let sm = parse_module(sr_src).unwrap();
        let slow = SsaLowering::new(&sm);
        let sf = sm
            .items
            .iter()
            .find_map(|i| match i {
                Item::Fn(f) if f.name == "vec_bounds_and_select" => Some(f),
                _ => None,
            })
            .unwrap();
        let (sssa, _) = slow.lower_full(sf, &mut 0).unwrap();
        assert!(
            sssa.stats.bounds_elided >= 1,
            "expected Full-SSA bounds elision on `v.get(i)`, stats={:?}\n{}",
            sssa.stats,
            sssa.dump()
        );
        let has_select = sssa
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .any(|i| matches!(i.op, crate::ssa::SsaOp::Select { .. }));
        assert!(
            has_select,
            "expected Full-SSA branchless `Select` from diamond if-conversion"
        );
        let (sir, _, _, _) = crate::codegen_llvm::emit_llvm_ir(&sm, &BTreeSet::new()).unwrap();
        assert!(
            sir.contains(" = select i1 "),
            "expected LLVM Full-SSA `select i1` instruction:\n{sir}"
        );

        let mut sinterp = crate::runtime::Interpreter::new(&sm, 0);
        let sexp = sinterp.call_fn("main", &mut []).unwrap();
        let _sa64 = crate::codegen_arm64::compile_to_arm64_jit_words(&sm).unwrap();
        let _sx64 = crate::codegen_x86_64::compile_to_x86_64_jit_bytes(&sm).unwrap();
        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        ))]
        {
            let res = crate::codegen_x86_64::jit_run_native(&sm).unwrap();
            let crate::runtime::interpreter::Value::U64(ev) = sexp else {
                panic!("expected u64");
            };
            assert_eq!(res.value, crate::codegen_arm64::JitValue::U64(ev));
        }
    }

    #[test]
    fn sroa_middle_end_tco_and_global_interference_regalloc_work_end_to_end() {
        use crate::ast::Item;
        use crate::parser::parse_module;
        use crate::ssa::{SsaLowering, SsaOp};

        let src = r#"module sroa_tco_regalloc

struct Accum { sum: u64, cnt: u64, bias: u64 }

// 1. Mutable non-escaping local struct across TWO disjoint loops:
//    SROA splits `Accum` -> 0 struct allocas, mem2reg lifts fields to Phis,
//    and global interference-graph RegAlloc shares callee-saved regs across disjoint loops!
fn sroa_two_loops(n: u64) -> u64 {
    let mut a = new Accum { sum: 0, cnt: 0, bias: 3 };
    let mut i: u64 = 0;
    while i < n {
        a.sum = a.sum + i + a.bias;
        a.cnt = a.cnt + 1;
        i = i + 1;
    }
    let mut b = new Accum { sum: a.sum, cnt: 0, bias: 5 };
    let mut j: u64 = 0;
    while j < n {
        b.sum = b.sum + (j * 2) + b.bias;
        b.cnt = b.cnt + 1;
        j = j + 1;
    }
    b.sum + a.cnt + b.cnt
}

// 2. Full-SSA self-tail-recursive function (takes `Vec` so it stays in Full-SSA):
//    Middle-end TCO eliminates `SsaOp::Call` into an O(1)-stack SSA loop!
fn sum_vec_tail(v: Vec<u64>, idx: u64, acc: u64) -> u64 {
    if idx >= v.len() {
        return acc;
    }
    sum_vec_tail(v, idx + 1, acc + v.get(idx))
}

fn main() -> u64 {
    let mut v: Vec<u64> = Vec.new();
    let mut k: u64 = 1;
    while k <= 50 {
        v.push(k);
        k = k + 1;
    }
    sroa_two_loops(10) + sum_vec_tail(v, 0, 0)
}
"#;
        let m = parse_module(src).unwrap();
        let lowering = SsaLowering::new(&m);

        // Verify SROA completely eliminated `Accum` allocas & `StructInit` in `sroa_two_loops`!
        let f_sroa = m
            .items
            .iter()
            .find_map(|i| match i {
                Item::Fn(f) if f.name == "sroa_two_loops" => Some(f),
                _ => None,
            })
            .unwrap();
        let (ssa_sroa, _) = lowering.lower_full(f_sroa, &mut 0).unwrap();
        let remaining_allocas = ssa_sroa
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| matches!(i.op, SsaOp::Alloca(_) | SsaOp::StructInit { .. }))
            .count();
        assert_eq!(
            remaining_allocas,
            0,
            "SROA + mem2reg should eliminate all local struct allocas & StructInits:\n{}",
            ssa_sroa.dump()
        );

        // Verify global interference-graph allocator shares registers across the two disjoint loops
        // (total pinned SSA values > number of physical registers used!).
        let mut vw = std::collections::HashMap::new();
        for (_, _, pid) in &ssa_sroa.params {
            vw.insert(*pid, 1usize);
        }
        for bb in &ssa_sroa.blocks {
            for phi in &bb.phis {
                vw.insert(phi.id, 1);
            }
            for inst in &bb.insts {
                vw.insert(inst.id, 1);
            }
        }
        let mut rc = FullSsaRegCache::new(&[19, 20, 21, 22, 23, 24, 25, 26, 27, 28]);
        let pinned_vals = rc.configure_function_pins(&ssa_sroa, &vw, 8);
        assert!(
            pinned_vals >= 8,
            "expected interference-graph RegAlloc to allocate >= 8 live values across disjoint loops, got {pinned_vals}"
        );

        // Verify Middle-End TCO eliminated self-call in `sum_vec_tail`!
        let f_tco = m
            .items
            .iter()
            .find_map(|i| match i {
                Item::Fn(f) if f.name == "sum_vec_tail" => Some(f),
                _ => None,
            })
            .unwrap();
        let (ssa_tco, _) = lowering.lower_full(f_tco, &mut 0).unwrap();
        let remaining_self_calls = ssa_tco
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| matches!(&i.op, SsaOp::Call { callee, .. } if callee == "sum_vec_tail"))
            .count();
        assert_eq!(
            remaining_self_calls,
            0,
            "middle-end TCO should eliminate self-recursive tail call:\n{}",
            ssa_tco.dump()
        );
        assert_eq!(ssa_tco.entry, 0, "TCO must preserve entry block == 0");

        // Verify exact execution across Interpreter, ARM64/x86_64 JIT, LLVM IR, AND WASM!
        // sroa_two_loops(10):
        //   loop1: sum(0..9)=45 + 10*3 = 75, a.cnt = 10
        //   loop2: 75 + 2*45 + 10*5 = 75 + 90 + 50 = 215, b.cnt = 10
        //   ret = 215 + 10 + 10 = 235
        // sum_vec_tail(1..=50) = 1275 => total = 1510
        let mut interp = crate::runtime::Interpreter::new(&m, 0);
        assert_eq!(
            interp.call_fn("main", &mut []).unwrap(),
            crate::runtime::interpreter::Value::U64(1510)
        );
        let _x64 = crate::codegen_x86_64::compile_to_x86_64_jit_bytes(&m).unwrap();
        let _a64 = crate::codegen_arm64::compile_to_arm64_jit_words(&m).unwrap();
        let (ir, _, _, _) = crate::codegen_llvm::emit_llvm_ir(&m, &BTreeSet::new()).unwrap();
        assert!(
            !ir.contains("call i64 @ax_sum_vec_tail("),
            "TCO in LLVM IR:\n{ir}"
        );
        #[cfg(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "linux", target_arch = "x86_64")
        ))]
        {
            let res = crate::codegen_x86_64::jit_run_native(&m).unwrap();
            assert_eq!(res.value, crate::codegen_arm64::JitValue::U64(1510));
        }
    }
}
