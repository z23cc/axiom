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

/// Callee-saved register allocator & intra-block write-through cache shared by ARM64
/// (`X19..X24`) and x86_64 (`RBX, R12..R15`) Full-SSA code generators.
///
/// Combines two tiers over the function's callee-saved register pool:
///   1. **Cross-block function-wide pins**: Up to `max_pins` hot single-def 1-word values
///      defined in the prologue or entry block (loop bounds, `Vec`/struct handles, invariant
///      params) receive dedicated callee-saved registers that survive block boundaries and calls.
///   2. **Intra-block LRU write-through cache**: Remaining callee-saved registers cache
///      short-lived slot accesses within each basic block with colored-slot `neg_off` invalidation.
#[derive(Debug, Clone)]
pub(crate) struct FullSsaRegCache {
    all_regs: Vec<u32>,
    regs: Vec<u32>,
    slots: Vec<Option<(crate::opt::ssa::ValueId, usize, usize, u64)>>,
    pinned: std::collections::HashMap<crate::opt::ssa::ValueId, u32>,
    pinned_live: BTreeSet<crate::opt::ssa::ValueId>,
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
            pinned_live: BTreeSet::new(),
            tick: 0,
            hits: 0,
        }
    }

    /// Analyze `ssa` and reserve up to `max_pins` dedicated callee-saved registers for the
    /// hottest cross-block / loop-used 1-word immutable values defined in prologue or `ssa.entry`.
    pub(crate) fn configure_function_pins(
        &mut self,
        ssa: &crate::opt::ssa::SsaFn,
        val_words: &std::collections::HashMap<crate::opt::ssa::ValueId, usize>,
        max_pins: usize,
    ) -> usize {
        use crate::opt::ssa::{SsaOp, Terminator, ValueId};
        use std::collections::HashMap;

        self.pinned.clear();
        self.pinned_live.clear();
        self.regs = self.all_regs.clone();
        self.slots = vec![None; self.regs.len()];

        let budget = max_pins.min(self.all_regs.len().saturating_sub(2));
        if budget == 0 || ssa.blocks.len() <= 1 {
            return 0;
        }

        // Collect 1-word single-def candidates defined in prologue (params) or entry block.
        let mut eligible: BTreeSet<ValueId> = BTreeSet::new();
        for (_, _, pid) in &ssa.params {
            if val_words.get(pid).copied() == Some(1) {
                eligible.insert(*pid);
            }
        }
        if let Some(entry_bb) = ssa.blocks.get(ssa.entry) {
            for inst in &entry_bb.insts {
                if val_words.get(&inst.id).copied() == Some(1)
                    && !matches!(
                        inst.op,
                        SsaOp::ConstStr(_)
                            | SsaOp::Alloca(_)
                            | SsaOp::Param(..)
                            | SsaOp::ParamPtr(..)
                    )
                {
                    eligible.insert(inst.id);
                }
            }
        }
        if eligible.is_empty() {
            return 0;
        }

        // Identify loop blocks via backedges (`succ <= bb.id`) so loop-invariant reads weigh 16x.
        let mut loop_blocks: BTreeSet<usize> = BTreeSet::new();
        for bb in &ssa.blocks {
            let succs: Vec<usize> = match bb.term {
                Terminator::Jump(t) => vec![t],
                Terminator::Branch {
                    then_bb, else_bb, ..
                } => vec![then_bb, else_bb],
                _ => Vec::new(),
            };
            for s in succs {
                if s <= bb.id {
                    for id in s..=bb.id {
                        loop_blocks.insert(id);
                    }
                }
            }
        }

        let mut scores: HashMap<ValueId, usize> = HashMap::new();
        for bb in &ssa.blocks {
            let weight = if loop_blocks.contains(&bb.id) {
                16
            } else if bb.id != ssa.entry {
                4
            } else {
                1
            };
            for phi in &bb.phis {
                for &(_, v) in &phi.incoming {
                    if eligible.contains(&v) {
                        *scores.entry(v).or_insert(0) += weight;
                    }
                }
            }
            for inst in &bb.insts {
                for v in inst.op.operands() {
                    if eligible.contains(&v) {
                        *scores.entry(v).or_insert(0) += weight;
                    }
                }
            }
            match bb.term {
                Terminator::Branch { cond, .. } if eligible.contains(&cond) => {
                    *scores.entry(cond).or_insert(0) += weight;
                }
                Terminator::Return(Some(v)) if eligible.contains(&v) => {
                    *scores.entry(v).or_insert(0) += weight;
                }
                _ => {}
            }
        }

        let mut ranked: Vec<(ValueId, usize)> =
            scores.into_iter().filter(|(_, sc)| *sc >= 8).collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut pinned_cnt = 0usize;
        let total_regs = self.all_regs.len();
        for (vid, _) in ranked.into_iter().take(budget) {
            let reg = self.all_regs[total_regs - 1 - pinned_cnt];
            self.pinned.insert(vid, reg);
            pinned_cnt += 1;
        }
        self.regs = self.all_regs[..total_regs - pinned_cnt].to_vec();
        self.slots = vec![None; self.regs.len()];
        pinned_cnt
    }

    /// Mark a pinned value as initialized at its def site (used by direct prologue/retreg stores).
    pub(crate) fn pin_on_def(&mut self, vid: crate::opt::ssa::ValueId) -> Option<u32> {
        if let Some(&preg) = self.pinned.get(&vid) {
            self.pinned_live.insert(vid);
            Some(preg)
        } else {
            None
        }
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
        if word == 0 && self.pinned_live.contains(&vid) {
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
                self.pinned_live.insert(vid);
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
    use std::collections::HashMap;

    let nblocks = ssa.blocks.len();
    if nblocks == 0 {
        return FullSsaSlotStats {
            slots_reused: 0,
            dead_slots_elided: 0,
        };
    }

    // Collect candidate 1-word non-dedicated instruction values and their definition sites.
    let mut candidates: BTreeSet<ValueId> = BTreeSet::new();
    let mut def_site: HashMap<ValueId, (BlockId, usize)> = HashMap::new();
    for bb in &ssa.blocks {
        for (idx, inst) in bb.insts.iter().enumerate() {
            if !val_offs.contains_key(&inst.id) && val_words.get(&inst.id).copied() == Some(1) {
                candidates.insert(inst.id);
                def_site.insert(inst.id, (bb.id, idx));
            }
        }
    }
    if candidates.is_empty() {
        return FullSsaSlotStats {
            slots_reused: 0,
            dead_slots_elided: 0,
        };
    }

    // Precompute outgoing phi-edge uses per predecessor block.
    let mut phi_edge_uses: Vec<BTreeSet<ValueId>> = vec![BTreeSet::new(); nblocks];
    for bb in &ssa.blocks {
        for phi in &bb.phis {
            for &(pred, val) in &phi.incoming {
                if pred < nblocks && candidates.contains(&val) {
                    phi_edge_uses[pred].insert(val);
                }
            }
        }
    }

    // Compute per-block upward-exposed uses (`ue_use`), definitions (`defs`), and last local use.
    let mut ue_use: Vec<BTreeSet<ValueId>> = vec![BTreeSet::new(); nblocks];
    let mut defs: Vec<BTreeSet<ValueId>> = vec![BTreeSet::new(); nblocks];
    let mut last_use_in_def_bb: HashMap<ValueId, usize> = HashMap::new();

    for bb in &ssa.blocks {
        let mut defined_here: BTreeSet<ValueId> = BTreeSet::new();
        for (idx, inst) in bb.insts.iter().enumerate() {
            for opnd in inst.op.operands() {
                if candidates.contains(&opnd) {
                    if defined_here.contains(&opnd) {
                        last_use_in_def_bb.insert(opnd, idx);
                    } else {
                        ue_use[bb.id].insert(opnd);
                    }
                }
            }
            if candidates.contains(&inst.id) {
                defined_here.insert(inst.id);
                defs[bb.id].insert(inst.id);
            }
        }
        let term_pt = bb.insts.len();
        let mut record_term = |v: ValueId| {
            if candidates.contains(&v) {
                if defined_here.contains(&v) {
                    last_use_in_def_bb.insert(v, term_pt);
                } else {
                    ue_use[bb.id].insert(v);
                }
            }
        };
        match bb.term {
            Terminator::Branch { cond, .. } => record_term(cond),
            Terminator::Return(Some(v)) => record_term(v),
            _ => {}
        }
    }

    // Standard iterative backward dataflow liveness over the CFG.
    let mut live_in: Vec<BTreeSet<ValueId>> = vec![BTreeSet::new(); nblocks];
    let mut live_out: Vec<BTreeSet<ValueId>> = vec![BTreeSet::new(); nblocks];
    loop {
        let mut changed = false;
        for b in (0..nblocks).rev() {
            let mut out_set = phi_edge_uses[b].clone();
            for &succ in &ssa.blocks[b].succs {
                if succ < nblocks {
                    out_set.extend(live_in[succ].iter().copied());
                }
            }
            let mut in_set = ue_use[b].clone();
            for &v in &out_set {
                if !defs[b].contains(&v) {
                    in_set.insert(v);
                }
            }
            if out_set != live_out[b] || in_set != live_in[b] {
                live_out[b] = out_set;
                live_in[b] = in_set;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Partition candidates into dead, block-local, and cross-block values.
    let mut dead_slots_elided = 0usize;
    let mut local_by_bb: Vec<Vec<(ValueId, usize, usize)>> = vec![Vec::new(); nblocks];
    let mut cross_block: BTreeSet<ValueId> = BTreeSet::new();

    for &v in &candidates {
        let (bb, def_idx) = def_site[&v];
        let escapes_bb = live_out[bb].contains(&v);
        if escapes_bb {
            cross_block.insert(v);
        } else if let Some(&last_use) = last_use_in_def_bb.get(&v) {
            local_by_bb[bb].push((v, def_idx, last_use));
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
        // Active intervals: `(last_use_idx, slot_idx)`. Free strictly AFTER `last_use_idx` so
        // an instruction never aliases its destination slot with any of its source slots!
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

    // 2. Pack cross-block 1-word values via conservative per-block interference graph coloring.
    if !cross_block.is_empty() {
        let mut adj: BTreeMap<ValueId, BTreeSet<ValueId>> =
            cross_block.iter().map(|&v| (v, BTreeSet::new())).collect();
        for bb in 0..nblocks {
            let mut present: Vec<ValueId> = live_in[bb]
                .iter()
                .chain(live_out[bb].iter())
                .chain(defs[bb].iter())
                .copied()
                .filter(|v| cross_block.contains(v))
                .collect();
            present.sort_unstable();
            present.dedup();
            for i in 0..present.len() {
                for j in (i + 1)..present.len() {
                    let a = present[i];
                    let b = present[j];
                    adj.get_mut(&a).unwrap().insert(b);
                    adj.get_mut(&b).unwrap().insert(a);
                }
            }
        }

        let mut cross_pool: Vec<usize> = Vec::new();
        let mut assigned_color: HashMap<ValueId, usize> = HashMap::new();
        for (&vid, neighbors) in &adj {
            let mut used_colors: BTreeSet<usize> = BTreeSet::new();
            for nb in neighbors {
                if let Some(&c) = assigned_color.get(nb) {
                    used_colors.insert(c);
                }
            }
            let color = (0..cross_pool.len())
                .find(|c| !used_colors.contains(c))
                .unwrap_or_else(|| {
                    *frame_bytes += 8;
                    cross_pool.push(*frame_bytes);
                    cross_pool.len() - 1
                });
            if color < cross_pool.len() && assigned_color.values().any(|&c| c == color) {
                slots_reused += 1;
            }
            assigned_color.insert(vid, color);
            val_offs.insert(vid, cross_pool[color]);
        }
    }

    FullSsaSlotStats {
        slots_reused,
        dead_slots_elided,
    }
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
    let b = Box2 { a: x, b: y };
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
        let (ssa, _) = lowering.lower_full(f, false, &mut 0).unwrap();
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
    let a = Acc { v: 3, bias: 7 };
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
}
