//! Complete AST -> Middle-End SSA IR lowering (`src/opt/ssa/lower.rs`).
//!
//! Lowers **100% of post-monomorphization Axiom functions** into typed CFG SSA IR (`SsaFn`)
//! so LLVM, ARM64 JIT, and x86_64 JIT consume ONE unified SSA IR with ZERO AST fallback.

mod byte_loops;
mod enums;
mod expr;
mod extern_call;
mod maps;
mod methods;
mod opened;
mod parallel;
mod patterns;
mod promote;
mod reduce;
mod stmt;
mod text;
mod wide_vec;

use self::opened::Opened;
pub(crate) use self::opened::opened_size;
use self::promote::optimize_full_ssa;
use self::reduce::Reduction;
use super::*;
use crate::opt::concurrent::CTX;
use crate::opt::generic_types::written_types;
use crate::opt::mono::REFUSED_CALL;
use crate::opt::unions::is_tagged;

/// The type as a program writes it.
fn written(ty: &TypeExpr) -> String {
    written_types(&ty.display())
}

fn join_branch_ty(acc: Option<TypeExpr>, next: TypeExpr) -> TypeExpr {
    match (acc, next) {
        (None, b) => b,
        (Some(a), _) if is_tagged(&a) => a,
        (_, b) if is_tagged(&b) => b,
        (Some(TypeExpr::F64), _) | (_, TypeExpr::F64) => TypeExpr::F64,
        (Some(TypeExpr::I64), _) | (_, TypeExpr::I64) => TypeExpr::I64,
        (Some(TypeExpr::Unit), b) => b,
        (Some(a), TypeExpr::Unit) => a,
        (Some(a), _) => a,
    }
}

#[derive(Clone)]
struct VarSlot {
    ptr: ValueId,
    ty: TypeExpr,
}

/// Source bindings point at unpromoted stack slots. Scope transitions are
/// keyed by the first value emitted after entering or leaving a block.
#[derive(Default)]
pub(crate) struct SsaDebug {
    pub slots: BTreeMap<ValueId, (String, Option<usize>)>,
    pub scopes: Vec<(usize, Span)>,
    pub scope_at: BTreeMap<ValueId, usize>,
    pub exits: BTreeMap<BlockId, (usize, Span)>,
    scope: usize,
}

struct FullLowerCtx<'m, 'c> {
    debug: Option<&'c mut SsaDebug>,
    module: &'m SsaLowering<'m>,
    par_counter: &'c mut usize,
    extra_workers: Vec<SsaFn>,
    blocks: Vec<BasicBlock>,
    cur_bb: BlockId,
    next_val: ValueId,
    val_types: HashMap<ValueId, TypeExpr>,
    arena_depth: usize,
    /// `(continue_bb, break_bb, arena_depth_at_entry)` stack for `break`/`continue` lowering.
    /// A range loop allocates its step block on the first lowered continue.
    loop_stack: Vec<(Option<BlockId>, BlockId, usize)>,
    current_ret_ty: TypeExpr,
    worker: Option<SsaWorkerKind>,
    /// A branch of `parallel` ends more than itself: the function, or a loop around the block.
    leaves: bool,
    /// The slots of a worker whose values do not go back to the parent.
    read_only: BTreeSet<ValueId>,
    /// The part of the accumulator in a `par_for` worker. It is not in the environment, so that
    /// nothing but `lower_term` can use it.
    reduction: Option<Reduction>,
    /// The accumulators of every `par_for` around this code, also of the function that starts a
    /// worker.
    totals: Vec<(String, BinOp)>,
    /// The next turn of the `par_for` around this code, and the arenas that are open there. A
    /// `return` in the body ends the turn.
    turn: Option<(BlockId, usize)>,
    /// The calls around this code whose bodies are lowered in place.
    opened: Vec<Opened>,
    /// The size of all bodies lowered in place so far, if this may happen at all.
    added: Option<usize>,
}

/// Who reads the lowered function.
#[derive(Clone, Copy, PartialEq)]
enum Reader {
    Wasm,
    Llvm,
    /// The backends that write machine code and have no optimizer of their own.
    Direct,
}

pub(super) fn lower_fn_to_full_ssa(
    f: &FnDef,
    module: &SsaLowering,
    par_counter: &mut usize,
) -> Result<(SsaFn, Vec<SsaFn>), String> {
    lower_full(f, module, par_counter, Reader::Wasm, None)
}

impl SsaLowering<'_> {
    pub(crate) fn lower_full_native(
        &self,
        f: &FnDef,
        par_counter: &mut usize,
    ) -> Result<(SsaFn, Vec<SsaFn>), String> {
        lower_full(f, self, par_counter, Reader::Llvm, None)
    }

    pub(super) fn lower_full_direct(
        &self,
        f: &FnDef,
        par_counter: &mut usize,
    ) -> Result<(SsaFn, Vec<SsaFn>), String> {
        lower_full(f, self, par_counter, Reader::Direct, None)
    }

    pub(crate) fn lower_full_debug(
        &self,
        f: &FnDef,
        par_counter: &mut usize,
        debug: &mut SsaDebug,
    ) -> Result<(SsaFn, Vec<SsaFn>), String> {
        lower_full(f, self, par_counter, Reader::Llvm, Some(debug))
    }
}

fn lower_full(
    f: &FnDef,
    module: &SsaLowering,
    par_counter: &mut usize,
    reader: Reader,
    debug: Option<&mut SsaDebug>,
) -> Result<(SsaFn, Vec<SsaFn>), String> {
    let mut ctx = FullLowerCtx::new(module, par_counter, f.ret_ty.clone());
    ctx.debug = debug;
    ctx.added = (reader == Reader::Direct).then_some(0);
    let entry = ctx.new_block("entry");
    ctx.cur_bb = entry;

    let mut env: BTreeMap<String, VarSlot> = BTreeMap::new();
    let mut ssa_params = Vec::with_capacity(f.params.len());
    let mut param_modes = Vec::with_capacity(f.params.len());
    for (idx, p) in f.params.iter().enumerate() {
        let pty = unwrap_ty(&p.ty);
        param_modes.push(p.mode);
        if p.mode == ParamMode::Mut {
            let ptr = ctx.emit(
                SsaType::Ptr("__slot".into()),
                TypeExpr::Named("__slot".into()),
                SsaOp::ParamPtr(idx, p.name.clone()),
                p.span,
            );
            ssa_params.push((p.name.clone(), SsaType::Ptr("__slot".into()), ptr));
            env.insert(p.name.clone(), VarSlot { ptr, ty: pty });
        } else {
            let sty = ctx.ssa_ty(&pty);
            let pv = ctx.emit(sty, pty.clone(), SsaOp::Param(idx, p.name.clone()), p.span);
            ssa_params.push((p.name.clone(), ctx.ssa_ty(&pty), pv));
            let slot = ctx.emit_alloca(&pty, p.span);
            if let Some(debug) = &mut ctx.debug {
                debug.slots.insert(slot, (p.name.clone(), Some(idx + 1)));
            }
            ctx.emit_store(slot, pv, p.span);
            env.insert(p.name.clone(), VarSlot { ptr: slot, ty: pty });
        }
    }

    ctx.enter_debug_scope(f.body.span);
    let accelerated = match (reader != Reader::Wasm, f.origin_module.as_deref()) {
        (true, Some("<stdlib>/std_bytes")) => ctx.lower_bytes_body(f, &ssa_params),
        _ => None,
    };
    let (terminated, tail_val) = match accelerated {
        Some(result) => (false, Some(result)),
        None => ctx.lower_block_contents(&f.body, &mut env, Some(&f.ret_ty))?,
    };
    if !terminated && !ctx.is_terminated(ctx.cur_bb) {
        let ret_ty = unwrap_ty(&f.ret_ty);
        let rv = if let Some(tv) = tail_val {
            Some(ctx.coerce(tv, &ret_ty, f.body.span))
        } else if ret_ty == TypeExpr::Unit {
            None
        } else {
            Some(ctx.default_val(&ret_ty, f.body.span))
        };
        if let (Some(debug), Some(tail)) = (&mut ctx.debug, &f.body.tail) {
            debug.exits.insert(ctx.cur_bb, (debug.scope, tail.span()));
        }
        ctx.set_term(ctx.cur_bb, Terminator::Return(rv));
    }
    ctx.refuse_wide_words()?;

    let mut extra = std::mem::take(&mut ctx.extra_workers);
    let mut ssa = SsaFn {
        name: f.name.clone(),
        params: ssa_params,
        ret_ty: ctx.ssa_ty(&unwrap_ty(&f.ret_ty)),
        blocks: ctx.blocks,
        entry,
        next_val: ctx.next_val,
        idom: Vec::new(),
        dom_children: Vec::new(),
        dom_frontiers: Vec::new(),
        region: Region::Block(entry),
        stats: SsaOptStats::default(),
        modified: false,
        has_early_return: false,
        var_types: BTreeMap::new(),
        is_full_ssa: true,
        param_modes,
        worker_kind: None,
    };
    ssa.rebuild_cfg_edges();
    ssa.compute_dominators();
    if ctx.debug.is_none() {
        optimize_full_ssa(&mut ssa, module, !f.memo, reader == Reader::Direct);
        if reader != Reader::Wasm && extra.is_empty() {
            byte_loops::accelerate(&mut ssa, f.body.span);
        }
    }
    for w in &mut extra {
        w.rebuild_cfg_edges();
        w.compute_dominators();
        if ctx.debug.is_none() {
            optimize_full_ssa(w, module, false, reader == Reader::Direct);
        }
    }
    Ok((ssa, extra))
}

fn unwrap_ty(mut ty: &TypeExpr) -> TypeExpr {
    while let TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) = ty {
        ty = inner;
    }
    ty.clone()
}

impl Guards for FullLowerCtx<'_, '_> {
    fn push(&mut self, ty: SsaType, op: SsaOp, span: Span) -> ValueId {
        self.emit_ty(ty.to_type_expr(), op, span)
    }

    fn block(&self) -> &[SsaInst] {
        &self.blocks[self.cur_bb].insts
    }
}

impl<'m, 'c> FullLowerCtx<'m, 'c> {
    fn enter_debug_scope(&mut self, span: Span) -> usize {
        let Some(debug) = &mut self.debug else {
            return 0;
        };
        let parent = debug.scope;
        debug.scopes.push((parent, span));
        debug.scope = debug.scopes.len();
        debug.scope_at.insert(self.next_val, debug.scope);
        parent
    }

    fn leave_debug_scope(&mut self, parent: usize) {
        if let Some(debug) = &mut self.debug {
            debug.scope = parent;
            debug.scope_at.insert(self.next_val, parent);
        }
    }

    fn new(module: &'m SsaLowering<'m>, par_counter: &'c mut usize, ret_ty: TypeExpr) -> Self {
        Self {
            module,
            debug: None,
            par_counter,
            extra_workers: Vec::new(),
            blocks: Vec::new(),
            cur_bb: 0,
            next_val: 0,
            val_types: HashMap::new(),
            arena_depth: 0,
            loop_stack: Vec::new(),
            current_ret_ty: unwrap_ty(&ret_ty),
            worker: None,
            leaves: false,
            read_only: BTreeSet::new(),
            reduction: None,
            totals: Vec::new(),
            turn: None,
            opened: Vec::new(),
            added: None,
        }
    }

    /// A union of types without a common representation is one word, and a struct or an enum does
    /// not fit into it. Neither does it fit into the word of a container.
    fn refuse_wide_words(&self) -> Result<(), String> {
        for inst in self.blocks.iter().flat_map(|block| &block.insts) {
            let ty = self.val_ty(inst.id);
            let boxed = match inst.op {
                SsaOp::BoxI64(val) => Some(self.val_ty(val)),
                SsaOp::UnboxI64 { .. } => Some(ty.clone()),
                _ => None,
            };
            if let Some(boxed) = boxed.filter(|ty| self.packet_words(ty).is_some()) {
                return Err(format!(
                    "ssa lower: line {}: a compiled program cannot keep a value of type `{}` in this container",
                    inst.span.line,
                    written(&boxed)
                ));
            }
            let TypeExpr::Union(parts) = &ty else {
                continue;
            };
            if parts.iter().any(|part| self.packet_words(part).is_some()) {
                return Err(format!(
                    "ssa lower: line {}: a compiled program cannot hold a value of type `{}`; use an enum with a variant for each",
                    inst.span.line,
                    written(&ty)
                ));
            }
        }
        Ok(())
    }

    /// Leaves the arenas inside of the outer `depth` ones.
    fn exit_arenas(&mut self, depth: usize, span: Span) {
        for _ in depth..self.arena_depth {
            self.emit_rt("axiom_arena_exit", &[], TypeExpr::Unit, span);
        }
    }

    fn check_writable(&self, name: &str, slot: ValueId) -> Result<(), String> {
        if self.read_only.contains(&slot) {
            return Err(format!(
                "ssa lower: a parallel body cannot give the outer variable '{name}' another value"
            ));
        }
        Ok(())
    }

    fn ssa_ty(&self, ty: &TypeExpr) -> SsaType {
        SsaType::from_type_expr_full(ty, self.module)
    }

    fn new_block(&mut self, label: &str) -> BlockId {
        let id = self.blocks.len();
        self.blocks.push(BasicBlock {
            id,
            label: format!("{label}_{id}"),
            phis: Vec::new(),
            insts: Vec::new(),
            term: Terminator::Unreachable,
            preds: Vec::new(),
            succs: Vec::new(),
        });
        id
    }

    fn is_terminated(&self, bb: BlockId) -> bool {
        !matches!(self.blocks[bb].term, Terminator::Unreachable)
            || self.blocks[bb]
                .insts
                .last()
                .is_some_and(|i| matches!(i.op, SsaOp::Trap))
    }

    fn set_term(&mut self, bb: BlockId, term: Terminator) {
        self.blocks[bb].term = term;
    }

    fn emit(&mut self, ssa_ty: SsaType, ty: TypeExpr, op: SsaOp, span: Span) -> ValueId {
        let id = self.next_val;
        self.next_val += 1;
        self.val_types.insert(id, unwrap_ty(&ty));
        self.blocks[self.cur_bb].insts.push(SsaInst {
            id,
            ty: ssa_ty,
            op,
            span,
        });
        id
    }

    fn emit_ty(&mut self, ty: TypeExpr, op: SsaOp, span: Span) -> ValueId {
        let u = unwrap_ty(&ty);
        let st = self.ssa_ty(&u);
        self.emit(st, u, op, span)
    }

    fn val_ty(&self, v: ValueId) -> TypeExpr {
        self.val_types.get(&v).cloned().unwrap_or(TypeExpr::U64)
    }

    fn emit_alloca(&mut self, ty: &TypeExpr, span: Span) -> ValueId {
        let u = unwrap_ty(ty);
        self.emit(
            SsaType::Ptr("__slot".into()),
            TypeExpr::Named("__slot".into()),
            SsaOp::Alloca(u),
            span,
        )
    }

    fn emit_load(&mut self, ptr: ValueId, ty: &TypeExpr, span: Span) -> ValueId {
        let u = unwrap_ty(ty);
        self.emit_ty(u.clone(), SsaOp::Load { ptr, ty: u }, span)
    }

    fn emit_store(&mut self, ptr: ValueId, val: ValueId, span: Span) {
        self.emit_ty(TypeExpr::Unit, SsaOp::Store { ptr, val }, span);
    }

    fn emit_unit(&mut self, span: Span) -> ValueId {
        self.emit_ty(TypeExpr::Unit, SsaOp::ConstUnit, span)
    }

    fn default_val(&mut self, ty: &TypeExpr, span: Span) -> ValueId {
        match unwrap_ty(ty) {
            TypeExpr::U64 => self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(0), span),
            TypeExpr::I64 => self.emit_ty(TypeExpr::I64, SsaOp::ConstInt(0), span),
            TypeExpr::F64 => self.emit_ty(TypeExpr::F64, SsaOp::ConstFloat(0.0), span),
            TypeExpr::Bool => self.emit_ty(TypeExpr::Bool, SsaOp::ConstBool(false), span),
            TypeExpr::Unit => self.emit_unit(span),
            other => {
                let z = self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(0), span);
                self.coerce(z, &other, span)
            }
        }
    }

    fn lower_mut_arg_ptr(
        &mut self,
        expr: &Expr,
        env: &BTreeMap<String, VarSlot>,
        span: Span,
    ) -> Result<(ValueId, TypeExpr), String> {
        match expr {
            Expr::Var(vname, _) => {
                let slot = env
                    .get(vname)
                    .ok_or_else(|| self.unknown_var(vname, span))?;
                self.check_writable(vname, slot.ptr)?;
                Ok((slot.ptr, slot.ty.clone()))
            }
            Expr::FieldAccess {
                expr: inner, field, ..
            } => {
                let (base_ptr, base_ty) = self.lower_mut_arg_ptr(inner, env, span)?;
                let TypeExpr::Named(sname) = base_ty else {
                    return Err(format!(
                        "ssa lower: mut field access '.{field}' requires struct base"
                    ));
                };
                let sdef = self
                    .module
                    .structs
                    .get(sname.as_str())
                    .cloned()
                    .ok_or_else(|| format!("ssa lower: unknown struct '{sname}'"))?;
                let fidx = sdef
                    .fields
                    .iter()
                    .position(|f| &f.name == field)
                    .ok_or_else(|| format!("ssa lower: missing field {sname}.{field}"))?;
                let fty = unwrap_ty(&sdef.fields[fidx].ty);
                let fptr = self.emit(
                    SsaType::Ptr("__slot".into()),
                    TypeExpr::Named("__slot".into()),
                    SsaOp::FieldAddr {
                        ptr: base_ptr,
                        struct_name: sname,
                        field_idx: fidx,
                        field_ty: fty.clone(),
                    },
                    span,
                );
                Ok((fptr, fty))
            }
            _ => Err("ssa lower: mut arg must be a variable or struct field".into()),
        }
    }

    fn int(&mut self, value: i128, span: Span) -> ValueId {
        self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(value), span)
    }

    fn word(&mut self, op: BinOp, lhs: ValueId, rhs: ValueId, span: Span) -> ValueId {
        self.binary(&TypeExpr::U64, op, lhs, rhs, span)
    }

    fn binary(
        &mut self,
        ty: &TypeExpr,
        op: BinOp,
        lhs: ValueId,
        rhs: ValueId,
        span: Span,
    ) -> ValueId {
        self.emit_ty(ty.clone(), SsaOp::BinOp { op, lhs, rhs }, span)
    }

    /// The fault of an integer that does not fit, if `cond`. A checked add faults even if nothing
    /// reads its result.
    fn overflow_if(&mut self, cond: ValueId, span: Span) {
        let one = self.coerce(cond, &TypeExpr::U64, span);
        let most = self.int(u64::MAX as i128, span);
        self.word(BinOp::Add, most, one, span);
    }

    fn tagged_union(&self, ty: &TypeExpr) -> Option<&'m TypestateDef> {
        let TypeExpr::Named(name) = ty else {
            return None;
        };
        if !is_tagged(ty) {
            return None;
        }
        self.module.typestates.get(name.as_str()).copied()
    }

    fn coerce(&mut self, val: ValueId, target: &TypeExpr, span: Span) -> ValueId {
        let from = self.val_ty(val);
        let to = unwrap_ty(target);
        if from == to {
            return val;
        }
        // A packet of `message_word`. It has one receiver, which frees it.
        if from == TypeExpr::Named(CTX.into()) && self.packet_words(&to).is_some() {
            let value = self.emit_load(val, &to, span);
            self.emit_rt("axiom_ctx_free", &[val], TypeExpr::Unit, span);
            return value;
        }
        if let Some(def) = self.tagged_union(&to) {
            let member = |v: &StateVariant| match (&from, &v.fields[0].ty) {
                (TypeExpr::Typestate(name, _), TypeExpr::Named(target)) => name == target,
                (got, expected) => got == expected,
            };
            // The checker also permits u64 -> i64. Prefer an exact match if both occur.
            let index = def.variants.iter().position(member).or_else(|| {
                def.variants
                    .iter()
                    .position(|v| from == TypeExpr::U64 && v.fields[0].ty == TypeExpr::I64)
            });
            if let Some(variant_idx) = index {
                let op = SsaOp::VariantInit {
                    typestate: def.name.clone(),
                    variant_idx,
                    fields: vec![val],
                };
                return self.emit_ty(to, op, span);
            }
        }
        self.emit_ty(to.clone(), SsaOp::Coerce { val, to_ty: to }, span)
    }

    // Replace only the native definition. Callers still pass and drop a by-value
    // Bytes aggregate, while the C routines operate on the packed vector handle.
    fn lower_bytes_body(
        &mut self,
        f: &FnDef,
        params: &[(String, SsaType, ValueId)],
    ) -> Option<ValueId> {
        let span = f.body.span;
        match (f.name.as_str(), params) {
            ("__bytes_utf8_prefix", [(_, _, data), (_, SsaType::Bool, reject)]) => {
                let reject = self.coerce(*reject, &TypeExpr::U64, span);
                Some(self.emit_rt(
                    "axiom_vec_u8_utf8_prefix",
                    &[*data, reject],
                    TypeExpr::U64,
                    span,
                ))
            }
            ("Bytes__from_base64", [(_, _, input)]) => {
                let data = self.emit_rt(
                    "axiom_vec_u8_from_base64",
                    &[*input],
                    TypeExpr::Named("Vec<u8>".into()),
                    span,
                );
                Some(self.emit_ty(
                    f.ret_ty.clone(),
                    SsaOp::StructInit {
                        name: "Bytes".into(),
                        fields: vec![data],
                    },
                    span,
                ))
            }
            (
                "Bytes__crc32" | "Bytes__crc32c" | "Bytes__to_base64" | "Bytes__sha256",
                [(_, SsaType::Agg(_), receiver)],
            ) => {
                let vec_ty = TypeExpr::Named("Vec<u8>".into());
                let data = self.emit_ty(
                    vec_ty.clone(),
                    SsaOp::FieldGet {
                        base: *receiver,
                        struct_name: "Bytes".into(),
                        field_idx: 0,
                    },
                    span,
                );
                let symbol = match f.name.as_str() {
                    "Bytes__crc32" => "axiom_vec_u8_crc32",
                    "Bytes__crc32c" => "axiom_vec_u8_crc32c",
                    "Bytes__to_base64" => "axiom_vec_u8_to_base64",
                    _ => "axiom_vec_u8_sha256",
                };
                if f.name != "Bytes__sha256" {
                    return Some(self.emit_rt(symbol, &[data], f.ret_ty.clone(), span));
                }
                let digest = self.emit_rt(symbol, &[data], vec_ty, span);
                Some(self.emit_ty(
                    f.ret_ty.clone(),
                    SsaOp::StructInit {
                        name: "Bytes".into(),
                        fields: vec![digest],
                    },
                    span,
                ))
            }
            _ => None,
        }
    }

    fn is_single_ptr_struct(&self, name: &str) -> bool {
        self.module.structs.get(name).is_some_and(|sd| {
            sd.fields.len() == 1 && matches!(&sd.fields[0].ty, TypeExpr::Named(p) if p == "Ptr")
        })
    }

    fn is_capturable_ty(&self, ty: &TypeExpr) -> bool {
        match unwrap_ty(ty) {
            TypeExpr::U64
            | TypeExpr::I64
            | TypeExpr::F64
            | TypeExpr::Bool
            | TypeExpr::Str
            | TypeExpr::Key(_) => true,
            TypeExpr::Named(n) => !self.module.is_aggregate(&n) || self.is_single_ptr_struct(&n),
            _ => false,
        }
    }
}

#[test]
#[should_panic(expected = "after lowering: SSA violation in `answer` bb0: use of undefined")]
fn full_ssa_verifies_before_the_single_block_early_return() {
    let module = crate::parser::parse_module("module m fn answer() -> u64 { 42 }").unwrap();
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected function")
    };
    let lowering = SsaLowering::new(&module);
    let (mut ssa, _) = lowering.lower_full(f, &mut 0).unwrap();
    assert_eq!(ssa.blocks.len(), 1);
    ssa.blocks[ssa.entry].term = Terminator::Return(Some(ssa.next_val));
    optimize_full_ssa(&mut ssa, &lowering, false, false);
}
