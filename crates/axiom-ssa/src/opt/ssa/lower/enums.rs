//! An enum that stays in one function becomes its tag and its fields, each in a slot of its own,
//! and a way into a `match` that knows the tag goes to its arm at once.

use super::*;

/// A `match` after an opened call, with what stands before its first test.
const MAX_COPIED: usize = 24;
/// What one function may gain from copied blocks.
const MAX_GROWTH: usize = 1024;

/// An enum whose fields are all words.
struct Shape {
    /// The type and the variant of each field, after the tag.
    fields: Vec<(TypeExpr, SsaType, usize)>,
    /// Where the fields of each variant start. Variants with the same fields can stand for each
    /// other in a pattern with `|`, so they have them in common.
    starts: Vec<usize>,
}

impl Shape {
    fn of(name: &str, module: &SsaLowering) -> Option<Self> {
        let def = module.typestates.get(name)?;
        let mut shape = Shape {
            fields: Vec::new(),
            starts: Vec::new(),
        };
        let layout = |variant: &StateVariant| -> Vec<_> {
            let fields = variant.fields.iter();
            fields.map(|f| (f.name.clone(), unwrap_ty(&f.ty))).collect()
        };
        for (nth, variant) in def.variants.iter().enumerate() {
            let mut before = def.variants[..nth].iter();
            if let Some(same) = before.position(|other| layout(other) == layout(variant)) {
                shape.starts.push(shape.starts[same]);
                continue;
            }
            shape.starts.push(shape.fields.len());
            for field in &variant.fields {
                let ty = unwrap_ty(&field.ty);
                let ssa_ty = SsaType::from_type_expr_full(&ty, module);
                if matches!(ssa_ty, SsaType::Agg(_) | SsaType::Unit) {
                    return None;
                }
                shape.fields.push((ty, ssa_ty, nth));
            }
        }
        (shape.fields.len() <= 4).then_some(shape)
    }
}

/// A table by value. The ids are dense, and hashing them took most of the time of this pass.
struct Ids<T>(Vec<Option<T>>);

impl<T> Ids<T> {
    fn of(ssa: &SsaFn) -> Self {
        Ids(std::iter::repeat_with(|| None).take(ssa.next_val).collect())
    }

    fn get(&self, id: &ValueId) -> Option<&T> {
        self.0.get(*id)?.as_ref()
    }

    fn contains_key(&self, id: &ValueId) -> bool {
        self.get(id).is_some()
    }

    fn insert(&mut self, id: ValueId, val: T) -> Option<T> {
        if self.0.len() <= id {
            self.0.resize_with(id + 1, || None);
        }
        self.0[id].replace(val)
    }
}

/// The tag is piece 0, and the fields follow.
type Piece = (ValueId, usize);

fn enum_name<'a>(ty: &'a TypeExpr, module: &SsaLowering) -> Option<&'a str> {
    match ty {
        TypeExpr::Named(name) | TypeExpr::Typestate(name, _) => module
            .typestates
            .contains_key(name.as_str())
            .then_some(name),
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => enum_name(inner, module),
        _ => None,
    }
}

fn inst(ssa: &mut SsaFn, ty: SsaType, op: SsaOp, span: Span) -> SsaInst {
    let id = ssa.next_val;
    ssa.next_val += 1;
    SsaInst { id, ty, op, span }
}

fn slot_of(ssa: &mut SsaFn, ty: TypeExpr, span: Span) -> SsaInst {
    inst(ssa, SsaType::Ptr("__slot".into()), SsaOp::Alloca(ty), span)
}

/// Splits what it can, and returns the new slots with the types of their values.
pub(super) fn split(ssa: &mut SsaFn, module: &SsaLowering) -> BTreeMap<ValueId, SsaType> {
    let insts = || ssa.blocks.iter().flat_map(|bb| &bb.insts);
    let reads = |inst: &SsaInst| {
        matches!(
            inst.op,
            SsaOp::VariantTag { .. } | SsaOp::VariantField { .. }
        )
    };
    if !insts().any(reads) {
        return BTreeMap::new();
    }

    let mut shapes: HashMap<String, Option<Shape>> = HashMap::new();
    let mut slots: BTreeMap<ValueId, String> = BTreeMap::new();
    for inst in insts() {
        let name = match &inst.op {
            SsaOp::Alloca(ty) => enum_name(ty, module),
            SsaOp::VariantTag { typestate, .. } => Some(typestate.as_str()),
            _ => None,
        };
        let Some(name) = name else { continue };
        let shape = shapes
            .entry(name.to_string())
            .or_insert_with(|| Shape::of(name, module));
        if shape.is_some() && matches!(inst.op, SsaOp::Alloca(_)) {
            slots.insert(inst.id, name.to_string());
        }
    }

    // A value of an enum under another type is the same value.
    let mut values: Ids<&str> = Ids::of(ssa);
    let mut origin: Ids<ValueId> = Ids::of(ssa);
    let mut order = ssa.compute_rpo();
    let reached: HashSet<BlockId> = order.iter().copied().collect();
    order.extend((0..ssa.blocks.len()).filter(|id| !reached.contains(id)));
    let ordered = || order.iter().flat_map(|&id| &ssa.blocks[id].insts);
    for inst in ordered() {
        let name = match &inst.ty {
            SsaType::Agg(ty) => enum_name(ty, module),
            _ => None,
        };
        let Some(name) = name else { continue };
        values.insert(inst.id, name);
        if let SsaOp::Coerce { val, .. } = inst.op
            && values.get(&val) == Some(&name)
        {
            origin.insert(inst.id, origin.get(&val).copied().unwrap_or(val));
        }
    }
    let root = |val: ValueId| origin.get(&val).copied().unwrap_or(val);

    // A slot is split if nothing needs its value or its address as a whole.
    let mut loads: Ids<ValueId> = Ids::of(ssa);
    for inst in insts() {
        if let SsaOp::Load { ptr, .. } = inst.op
            && slots.contains_key(&ptr)
        {
            loads.insert(inst.id, ptr);
        }
    }
    let mut whole: BTreeSet<ValueId> = BTreeSet::new();
    let mut copies: Vec<(ValueId, ValueId)> = Vec::new();
    {
        let mut keep = |val: ValueId| {
            if slots.contains_key(&val) {
                whole.insert(val);
            }
            if let Some(&slot) = loads.get(&root(val)) {
                whole.insert(slot);
            }
        };
        for bb in &ssa.blocks {
            for phi in &bb.phis {
                phi.incoming.iter().for_each(|&(_, val)| keep(val));
            }
            for inst in &bb.insts {
                match &inst.op {
                    SsaOp::Load { ptr, .. } if slots.contains_key(ptr) => {
                        if values.get(&inst.id) != Some(&slots[ptr].as_str()) {
                            keep(*ptr);
                        }
                    }
                    SsaOp::Store { ptr, val } if slots.contains_key(ptr) => {
                        if slots.contains_key(val) {
                            keep(*val);
                        }
                        if values.get(val) != Some(&slots[ptr].as_str()) {
                            keep(*ptr);
                            keep(*val);
                        } else if let Some(&from) = loads.get(&root(*val)) {
                            copies.push((from, *ptr));
                        }
                    }
                    SsaOp::VariantTag { base, typestate }
                    | SsaOp::VariantField {
                        base, typestate, ..
                    } => {
                        if values.get(base) != Some(&typestate.as_str()) {
                            keep(*base);
                        }
                    }
                    SsaOp::Coerce { .. } if origin.contains_key(&inst.id) => {}
                    op => op.visit_operands(&mut keep),
                }
            }
            match bb.term {
                Terminator::Branch { cond, .. } => keep(cond),
                Terminator::Return(Some(val)) => keep(val),
                _ => {}
            }
        }
    }
    while let Some(&(from, _)) = copies
        .iter()
        .find(|(from, to)| whole.contains(to) && !whole.contains(from))
    {
        whole.insert(from);
    }

    // The pieces that something reads.
    let mut read: BTreeSet<Piece> = BTreeSet::new();
    let piece_of = |op: &SsaOp| match op {
        SsaOp::VariantTag { base, .. } => Some((*base, 0)),
        SsaOp::VariantField {
            base,
            typestate,
            variant_idx,
            field_idx,
            ..
        } => {
            let shape = shapes.get(typestate)?.as_ref()?;
            Some((*base, 1 + shape.starts[*variant_idx] + field_idx))
        }
        _ => None,
    };
    for inst in insts() {
        if let Some((base, piece)) = piece_of(&inst.op)
            && let Some(slot) = loads.get(&root(base))
        {
            read.insert((*slot, piece));
        }
    }
    let mut todo: Vec<Piece> = read.iter().copied().collect();
    while let Some((slot, piece)) = todo.pop() {
        for &(from, _) in copies.iter().filter(|(_, to)| *to == slot) {
            if read.insert((from, piece)) {
                todo.push((from, piece));
            }
        }
    }

    // What the rest needs to know of the old instructions.
    enum Value {
        Variant(usize, Vec<(ValueId, Option<SsaType>)>),
        Loaded(ValueId),
        /// The value that no arm of a `match` gives.
        Zero,
        Other,
    }
    let zeros = insts().filter(|inst| matches!(inst.op, SsaOp::ConstInt(0)));
    let zeros: HashSet<ValueId> = zeros.map(|inst| inst.id).collect();
    let types = ssa.value_types_map();
    let mut known: Ids<Value> = Ids::of(ssa);
    for inst in insts().filter(|inst| values.contains_key(&inst.id)) {
        let value = match &inst.op {
            SsaOp::VariantInit {
                variant_idx,
                fields,
                ..
            } => {
                let typed = |&val: &ValueId| (val, types[val].cloned());
                Value::Variant(*variant_idx, fields.iter().map(typed).collect())
            }
            SsaOp::Load { ptr, .. } if slots.contains_key(ptr) && !whole.contains(ptr) => {
                Value::Loaded(*ptr)
            }
            SsaOp::Coerce { val, .. } if !values.contains_key(val) => {
                if zeros.contains(val) {
                    Value::Zero
                } else {
                    Value::Other
                }
            }
            _ => Value::Other,
        };
        known.insert(inst.id, value);
    }
    slots.retain(|slot, _| !whole.contains(slot));
    let tag_ty = (TypeExpr::U64, SsaType::U64);
    let type_of = |name: &str, piece: usize| {
        let shape = shapes[name].as_ref().expect("a split enum has a shape");
        match piece.checked_sub(1) {
            None => tag_ty.clone(),
            Some(field) => {
                let (ty, ssa_ty, _) = &shape.fields[field];
                (ty.clone(), ssa_ty.clone())
            }
        }
    };

    let mut words: BTreeMap<ValueId, SsaType> = BTreeMap::new();
    let mut slot_pieces: BTreeMap<Piece, ValueId> = BTreeMap::new();
    let mut new_slots = Vec::new();
    for (&slot, name) in &slots {
        for &(_, piece) in read.range((slot, 0)..=(slot, usize::MAX)) {
            let (ty, ssa_ty) = type_of(name, piece);
            let alloca = slot_of(ssa, ty, Span::default());
            words.insert(alloca.id, ssa_ty);
            slot_pieces.insert((slot, piece), alloca.id);
            new_slots.push(alloca);
        }
    }

    // The pieces of a loaded value are read where the value was.
    let mut loaded: BTreeMap<Piece, ValueId> = BTreeMap::new();
    for bb in &ssa.blocks {
        for inst in &bb.insts {
            if let Some(Value::Loaded(slot)) = known.get(&inst.id) {
                for (&(_, piece), _) in slot_pieces.range((*slot, 0)..=(*slot, usize::MAX)) {
                    loaded.insert((inst.id, piece), ssa.next_val);
                    ssa.next_val += 1;
                }
            }
        }
    }

    for block in 0..ssa.blocks.len() {
        let old = std::mem::take(&mut ssa.blocks[block].insts);
        let mut new = Vec::with_capacity(old.len() + 4);
        for mut item in old {
            let span = item.span;
            if slots.contains_key(&item.id) {
                continue;
            }
            if let Some(Value::Loaded(slot)) = known.get(&item.id) {
                for (&(_, piece), &ptr) in slot_pieces.range((*slot, 0)..=(*slot, usize::MAX)) {
                    let (ty, ssa_ty) = type_of(&slots[slot], piece);
                    new.push(SsaInst {
                        id: loaded[&(item.id, piece)],
                        ty: ssa_ty,
                        op: SsaOp::Load { ptr, ty },
                        span,
                    });
                }
                continue;
            }
            // A value that is no longer there has no other type either.
            if matches!(item.op, SsaOp::Coerce { .. })
                && matches!(known.get(&root(item.id)), Some(Value::Loaded(_)))
            {
                continue;
            }
            if let SsaOp::Store { ptr, val } = item.op
                && let Some(name) = slots.get(&ptr)
            {
                let val = root(val);
                for (&(_, piece), &to) in slot_pieces.range((ptr, 0)..=(ptr, usize::MAX)) {
                    let (ty, ssa_ty) = type_of(name, piece);
                    let shape = shapes[name].as_ref().expect("a split enum has a shape");
                    let part = match known.get(&val).expect("a value of the enum") {
                        Value::Loaded(_) => loaded[&(val, piece)],
                        Value::Other => {
                            let op = match piece.checked_sub(1) {
                                None => SsaOp::VariantTag {
                                    base: val,
                                    typestate: name.clone(),
                                },
                                Some(field) => {
                                    let variant_idx = shape.fields[field].2;
                                    SsaOp::VariantField {
                                        base: val,
                                        typestate: name.clone(),
                                        variant_idx,
                                        field_idx: field - shape.starts[variant_idx],
                                        field_ty: ty,
                                    }
                                }
                            };
                            let read = inst(ssa, ssa_ty, op, span);
                            new.push(read);
                            ssa.next_val - 1
                        }
                        Value::Variant(variant, fields) => {
                            let field = piece.checked_sub(1);
                            let given = field.and_then(|field| {
                                fields.get(field.checked_sub(shape.starts[*variant])?)
                            });
                            match given {
                                Some(field) => typed(ssa, field, ty, ssa_ty, span, &mut new),
                                None if piece == 0 => {
                                    constant(ssa, &ty, ssa_ty, *variant, span, &mut new)
                                }
                                None => constant(ssa, &ty, ssa_ty, 0, span, &mut new),
                            }
                        }
                        Value::Zero => constant(ssa, &ty, ssa_ty, 0, span, &mut new),
                    };
                    let op = SsaOp::Store { ptr: to, val: part };
                    new.push(inst(ssa, SsaType::Unit, op, span));
                }
                continue;
            }
            if let Some((base, piece)) = piece_of(&item.op) {
                let base = root(base);
                match known.get(&base) {
                    Some(Value::Loaded(_)) => item.op = SsaOp::Copy(loaded[&(base, piece)]),
                    Some(Value::Variant(variant, _)) if piece == 0 => {
                        item.op = SsaOp::ConstInt(*variant as i128);
                    }
                    Some(Value::Variant(variant, fields)) => {
                        if let SsaOp::VariantField {
                            variant_idx,
                            field_idx,
                            field_ty,
                            ..
                        } = &item.op
                            && variant_idx == variant
                        {
                            let (val, ty) = fields[*field_idx].clone();
                            item.op = if ty.as_ref() == Some(&item.ty) {
                                SsaOp::Copy(val)
                            } else {
                                let to_ty = unwrap_ty(field_ty);
                                SsaOp::Coerce { val, to_ty }
                            };
                        }
                    }
                    _ => {}
                }
            }
            new.push(item);
        }
        ssa.blocks[block].insts = new;
    }
    let entry = ssa.entry;
    ssa.blocks[entry].insts.splice(0..0, new_slots);

    words.extend(thread_known_tags(ssa, &slot_pieces));
    drop_unread(ssa, &words);
    ssa.rebuild_cfg_edges();
    ssa.compute_dominators();
    words
}

fn constant(
    ssa: &mut SsaFn,
    ty: &TypeExpr,
    ssa_ty: SsaType,
    n: usize,
    span: Span,
    out: &mut Vec<SsaInst>,
) -> ValueId {
    let op = match ssa_ty {
        SsaType::F64 => SsaOp::ConstFloat(0.0),
        SsaType::Bool => SsaOp::ConstBool(false),
        SsaType::U64 | SsaType::I64 => SsaOp::ConstInt(n as i128),
        _ => {
            let zero = inst(ssa, SsaType::U64, SsaOp::ConstInt(0), span);
            let val = zero.id;
            out.push(zero);
            SsaOp::Coerce {
                val,
                to_ty: ty.clone(),
            }
        }
    };
    let made = inst(ssa, ssa_ty, op, span);
    let id = made.id;
    out.push(made);
    id
}

/// `val` as a value of the type of its slot.
fn typed(
    ssa: &mut SsaFn,
    (val, has_ty): &(ValueId, Option<SsaType>),
    to_ty: TypeExpr,
    ssa_ty: SsaType,
    span: Span,
    out: &mut Vec<SsaInst>,
) -> ValueId {
    let val = *val;
    if has_ty.as_ref() == Some(&ssa_ty) {
        return val;
    }
    let made = inst(ssa, ssa_ty, SsaOp::Coerce { val, to_ty }, span);
    let id = made.id;
    out.push(made);
    id
}

/// Removes the slots of `words` that nothing loads.
fn drop_unread(ssa: &mut SsaFn, words: &BTreeMap<ValueId, SsaType>) {
    let mut unread: HashSet<ValueId> = words.keys().copied().collect();
    for inst in ssa.blocks.iter().flat_map(|bb| &bb.insts) {
        if let SsaOp::Load { ptr, .. } = inst.op {
            unread.remove(&ptr);
        }
    }
    for bb in &mut ssa.blocks {
        bb.insts.retain(|inst| match inst.op {
            SsaOp::Store { ptr, .. } => !unread.contains(&ptr),
            _ => !unread.contains(&inst.id),
        });
    }
}

/// A block that ends in a jump to a test of a tag, and has just set this tag, gets its own copy of
/// the way to the arm.
fn thread_known_tags(
    ssa: &mut SsaFn,
    pieces: &BTreeMap<Piece, ValueId>,
) -> BTreeMap<ValueId, SsaType> {
    let mut new_slots = BTreeMap::new();
    let own: HashSet<ValueId> = pieces.values().copied().collect();
    let tags: HashSet<ValueId> = (pieces.iter())
        .filter(|((_, piece), _)| *piece == 0)
        .map(|(_, &slot)| slot)
        .collect();
    ssa.rebuild_cfg_edges();
    ssa.compute_dominators();
    let reads_tag = |bb: &BasicBlock| {
        let mut set = HashSet::new();
        bb.insts.iter().any(|inst| match inst.op {
            SsaOp::Store { ptr, .. } => {
                set.insert(ptr);
                false
            }
            SsaOp::Load { ptr, .. } => tags.contains(&ptr) && !set.contains(&ptr),
            _ => false,
        })
    };
    // The way from such a block to its test is part of it.
    let mut joined = false;
    for id in 0..ssa.blocks.len() {
        if ssa.blocks[id].preds.len() < 2 || !reads_tag(&ssa.blocks[id]) {
            continue;
        }
        while let Terminator::Jump(next) = ssa.blocks[id].term
            && next != id
            && ssa.blocks[next].preds == [id]
            && ssa.blocks[next].phis.is_empty()
            && ssa.blocks[id].insts.len() + ssa.blocks[next].insts.len() <= MAX_COPIED
        {
            let mut insts = std::mem::take(&mut ssa.blocks[next].insts);
            ssa.blocks[id].insts.append(&mut insts);
            ssa.blocks[id].term = ssa.blocks[next].term;
            ssa.blocks[next].term = Terminator::Unreachable;
            for after in std::mem::take(&mut ssa.blocks[next].succs) {
                for pred in &mut ssa.blocks[after].preds {
                    if *pred == next {
                        *pred = id;
                    }
                }
            }
            joined = true;
        }
    }
    if joined {
        ssa.rebuild_cfg_edges();
        ssa.compute_dominators();
    }
    let fits = |bb: &&BasicBlock| {
        bb.preds.len() >= 2
            && bb.phis.is_empty()
            && bb.insts.len() <= MAX_COPIED
            && matches!(bb.term, Terminator::Branch { .. } | Terminator::Jump(_))
            && !bb.preds.iter().any(|&pred| ssa.dominates(bb.id, pred))
            && reads_tag(bb)
    };
    let mut joins: BTreeSet<BlockId> = ssa.blocks.iter().filter(fits).map(|bb| bb.id).collect();
    if joins.is_empty() {
        return new_slots;
    }

    // A value of such a block goes to other blocks through a slot, for it gets several definitions.
    let mut home: Ids<(BlockId, SsaType)> = Ids::of(ssa);
    let mut moved = Vec::new();
    for &id in &joins {
        for inst in &ssa.blocks[id].insts {
            if !matches!(inst.op, SsaOp::Alloca(_)) {
                home.insert(inst.id, (id, inst.ty.clone()));
            }
        }
    }
    let mut leaving: BTreeMap<ValueId, (BlockId, SsaType)> = BTreeMap::new();
    for bb in &ssa.blocks {
        let mut uses = |val: ValueId| {
            if let Some((id, ty)) = home.get(&val)
                && *id != bb.id
            {
                leaving.insert(val, (*id, ty.clone()));
            }
        };
        for phi in &bb.phis {
            // A join could get a new way into a block with a phi. Leave it alone.
            phi.incoming.iter().for_each(|&(_, val)| uses(val));
        }
        for inst in &bb.insts {
            inst.op.visit_operands(&mut uses);
        }
        match bb.term {
            Terminator::Branch { cond, .. } => uses(cond),
            Terminator::Return(Some(val)) => uses(val),
            _ => {}
        }
    }
    for (id, ty) in leaving.values() {
        let is_word = match ty {
            SsaType::Ptr(name) => name != "__slot",
            ty => !matches!(ty, SsaType::Agg(_) | SsaType::Unit),
        };
        if !is_word {
            joins.remove(id);
        }
    }
    for bb in ssa.blocks.iter().filter(|bb| !bb.phis.is_empty()) {
        bb.preds.iter().for_each(|pred| {
            joins.remove(pred);
        });
    }
    leaving.retain(|_, (id, _)| joins.contains(id));
    let mut via: Ids<ValueId> = Ids::of(ssa);
    for (&val, (_, ty)) in &leaving {
        let slot = slot_of(ssa, ty.to_type_expr(), Span::default());
        new_slots.insert(slot.id, ty.clone());
        via.insert(val, slot.id);
        moved.push(slot);
    }
    for block in 0..ssa.blocks.len() {
        let old = std::mem::take(&mut ssa.blocks[block].insts);
        let mut new = Vec::with_capacity(old.len());
        let is_join = joins.contains(&block);
        let mut here: HashMap<ValueId, ValueId> = HashMap::new();
        // The value as this block has it, if that is another one.
        let mut load = |ssa: &mut SsaFn, val: ValueId, span: Span, new: &mut Vec<SsaInst>| {
            if !via.contains_key(&val) {
                return None;
            }
            if let Some((id, ty)) = leaving.get(&val)
                && *id != block
                && !here.contains_key(&val)
            {
                let op = SsaOp::Load {
                    ptr: *via.get(&val)?,
                    ty: ty.to_type_expr(),
                };
                let read = inst(ssa, ty.clone(), op, span);
                here.insert(val, read.id);
                new.push(read);
            }
            here.get(&val).copied()
        };
        for mut item in old {
            if is_join && matches!(item.op, SsaOp::Alloca(_)) {
                moved.push(item);
                continue;
            }
            let mut is_moved = false;
            item.op
                .visit_operands(|val| is_moved |= via.contains_key(&val));
            if is_moved {
                let mut map = HashMap::new();
                for val in item.op.operands() {
                    if let Some(here) = load(ssa, val, item.span, &mut new) {
                        map.insert(val, here);
                    }
                }
                item.op.remap_operands(&map);
            }
            let (id, span) = (item.id, item.span);
            new.push(item);
            if let Some(&ptr) = via.get(&id) {
                new.push(inst(
                    ssa,
                    SsaType::Unit,
                    SsaOp::Store { ptr, val: id },
                    span,
                ));
            }
        }
        let mut term = ssa.blocks[block].term;
        if let Terminator::Branch { cond: val, .. } | Terminator::Return(Some(val)) = &mut term {
            *val = load(ssa, *val, Span::default(), &mut new).unwrap_or(*val);
        }
        ssa.blocks[block].term = term;
        ssa.blocks[block].insts = new;
    }
    let entry = ssa.entry;
    ssa.blocks[entry].insts.splice(0..0, moved);

    #[derive(Clone, Copy, PartialEq)]
    enum Const {
        Int(i128),
        Bool(bool),
    }
    let mut consts: Ids<Const> = Ids::of(ssa);
    for inst in ssa.blocks.iter().flat_map(|bb| &bb.insts) {
        match inst.op {
            SsaOp::ConstInt(n) => consts.insert(inst.id, Const::Int(n)),
            SsaOp::ConstBool(b) => consts.insert(inst.id, Const::Bool(b)),
            _ => None,
        };
    }
    let mut ways: HashMap<BlockId, usize> = (joins.iter())
        .map(|&id| (id, ssa.blocks[id].preds.len()))
        .collect();
    let mut growth = 0;
    for id in ssa.compute_rpo() {
        // What the slots hold at the end of the block.
        let mut held: HashMap<ValueId, ValueId> = HashMap::new();
        let mut seen = 0;
        while let Terminator::Jump(join) = ssa.blocks[id].term
            && join != id
            && joins.contains(&join)
            && ways[&join] > 0
        {
            for inst in &ssa.blocks[id].insts[seen..] {
                if let SsaOp::Store { ptr, val } = inst.op {
                    held.insert(ptr, val);
                }
            }
            let copied = ssa.blocks[join].insts.clone();
            let knows = copied.iter().any(|inst| {
                matches!(inst.op, SsaOp::Load { ptr, .. } if tags.contains(&ptr)
                    && held.get(&ptr).is_some_and(|val| consts.contains_key(val)))
            });
            if !knows || growth + copied.len() > MAX_GROWTH {
                break;
            }
            growth += copied.len();
            let mut map: HashMap<ValueId, ValueId> = HashMap::new();
            for mut item in copied {
                item.op.remap_operands(&map);
                let old = item.id;
                match item.op {
                    SsaOp::Load { ptr, .. } if own.contains(&ptr) && held.contains_key(&ptr) => {
                        map.insert(old, held[&ptr]);
                        continue;
                    }
                    SsaOp::Copy(val) => {
                        map.insert(old, val);
                        continue;
                    }
                    SsaOp::Store { ptr, val } => {
                        held.insert(ptr, val);
                    }
                    SsaOp::BinOp {
                        op: BinOp::Eq,
                        lhs,
                        rhs,
                    } => {
                        if let (Some(a), Some(b)) = (consts.get(&lhs), consts.get(&rhs)) {
                            item.op = SsaOp::ConstBool(a == b);
                        }
                    }
                    _ => {}
                }
                item.id = ssa.next_val;
                ssa.next_val += 1;
                map.insert(old, item.id);
                match item.op {
                    SsaOp::ConstInt(n) => consts.insert(item.id, Const::Int(n)),
                    SsaOp::ConstBool(b) => consts.insert(item.id, Const::Bool(b)),
                    _ => None,
                };
                ssa.blocks[id].insts.push(item);
            }
            seen = ssa.blocks[id].insts.len();
            let new_val = |val: ValueId| map.get(&val).copied().unwrap_or(val);
            let term = match ssa.blocks[join].term {
                Terminator::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } => match consts.get(&new_val(cond)) {
                    Some(Const::Bool(b)) => Terminator::Jump(if *b { then_bb } else { else_bb }),
                    _ => Terminator::Branch {
                        cond: new_val(cond),
                        then_bb,
                        else_bb,
                    },
                },
                term => term,
            };
            ssa.blocks[id].term = term;
            let left = ways.get_mut(&join).expect("a join");
            *left -= 1;
            if *left == 0 {
                ssa.blocks[join].insts.clear();
                ssa.blocks[join].term = Terminator::Unreachable;
            }
            // The new target has one way more, and the old one keeps its own.
            let (next, other) = match term {
                Terminator::Jump(next) => (Some(next), None),
                Terminator::Branch {
                    then_bb, else_bb, ..
                } => (Some(then_bb), Some(else_bb).filter(|bb| *bb != then_bb)),
                _ => (None, None),
            };
            for next in next.into_iter().chain(other) {
                if let Some(ways) = ways.get_mut(&next) {
                    *ways += 1;
                }
            }
        }
    }
    new_slots
}
