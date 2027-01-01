//! Calls of small functions on enums, lowered in place. The direct machine-code backends have no
//! inliner of their own, and a call would pass an `Option` through memory.

use super::*;
use crate::verify::smt::index::{Node, walk_block};

/// Large enough for the readers of numbers in `std_result`.
const MAX_NODES: usize = 72;
/// What all opened calls of one function may add to it.
const MAX_ADDED: usize = 4096;

/// A call whose body is being lowered in its caller.
pub(super) struct Opened {
    name: String,
    /// Where a `return` goes on, and the slot for its value.
    end: BlockId,
    result: Option<ValueId>,
    /// The arenas that are open around the call.
    arenas: usize,
}

/// The size of `f` if its callers contain its body. Their cached code then depends on the body, so
/// `codegen_keys` asks here too.
pub(crate) fn opened_size(f: &FnDef, is_enum: impl Fn(&str) -> bool) -> Option<usize> {
    let on_enum = |ty: &TypeExpr| matches!(unwrap_ty(ty), TypeExpr::Named(name) | TypeExpr::Typestate(name, _) if is_enum(&name));
    if !(on_enum(&f.ret_ty) || f.params.iter().any(|p| on_enum(&p.ty)))
        || f.memo
        || f.fast_math
        || f.reactive
        || f.tier == Tier::Gpu
        || !f.type_params.is_empty()
        || f.origin_module.as_deref() == Some("<stdlib>/std_bytes")
    {
        return None;
    }
    let mut size = 0;
    let mut fits = true;
    walk_block(&f.body, &mut |node| {
        size += 1;
        fits &= match node {
            Node::Stmt(Stmt::ParFor { .. } | Stmt::Parallel { .. } | Stmt::Spawn { .. }) => false,
            Node::Expr(Expr::Call { callee, .. }) => callee != &f.name,
            Node::Expr(
                Expr::TableIndex { .. }
                | Expr::Handle { .. }
                | Expr::Closure { .. }
                | Expr::TierRpc { .. },
            ) => false,
            _ => true,
        };
    });
    (fits && size <= MAX_NODES).then_some(size)
}

impl<'m> FullLowerCtx<'m, '_> {
    /// The function that a call opens, if it does.
    pub(super) fn opens(&mut self, callee: &str) -> Option<&'m FnDef> {
        let size = *self.added.as_ref().and(self.module.opened.get(callee))?;
        let added = self.added.as_mut()?;
        if *added + size > MAX_ADDED || self.opened.iter().any(|call| call.name == callee) {
            return None;
        }
        *added += size;
        self.module.fns.get(callee).copied()
    }

    /// `args` are the values of the parameters, and the slot of a `mut` one.
    pub(super) fn open_call(
        &mut self,
        f: &'m FnDef,
        args: &[(ParamMode, ValueId)],
        span: Span,
    ) -> Result<ValueId, String> {
        let mut env = BTreeMap::new();
        for (param, &(mode, val)) in f.params.iter().zip(args) {
            let ty = unwrap_ty(&param.ty);
            let ptr = if mode == ParamMode::Mut {
                val
            } else {
                let slot = self.emit_alloca(&ty, span);
                self.emit_store(slot, val, span);
                slot
            };
            env.insert(param.name.clone(), VarSlot { ptr, ty });
        }
        let ret_ty = unwrap_ty(&f.ret_ty);
        let result = (ret_ty != TypeExpr::Unit).then(|| self.emit_alloca(&ret_ty, span));
        let end = self.new_block("opened_end");
        self.opened.push(Opened {
            name: f.name.clone(),
            end,
            result,
            arenas: self.arena_depth,
        });
        // The body sees neither the accumulators nor the loops of the caller.
        let outer_ret_ty = std::mem::replace(&mut self.current_ret_ty, ret_ty.clone());
        let outer_reduction = self.reduction.take();
        let outer_totals = std::mem::take(&mut self.totals);
        let outer_loops = std::mem::take(&mut self.loop_stack);
        let (terminated, tail) = self.lower_block_contents(&f.body, &mut env, Some(&f.ret_ty))?;
        if !terminated && !self.is_terminated(self.cur_bb) {
            self.return_from_opened(tail, span);
        }
        self.current_ret_ty = outer_ret_ty;
        self.reduction = outer_reduction;
        self.totals = outer_totals;
        self.loop_stack = outer_loops;
        self.opened.pop();
        self.cur_bb = end;
        Ok(match result {
            Some(slot) => self.emit_load(slot, &ret_ty, span),
            None => self.emit_unit(span),
        })
    }

    pub(super) fn return_from_opened(&mut self, value: Option<ValueId>, span: Span) {
        let ret_ty = self.current_ret_ty.clone();
        let call = self.opened.last().expect("an opened call");
        let (end, slot, arenas) = (call.end, call.result, call.arenas);
        if let Some(slot) = slot {
            let value = match value {
                Some(value) => self.coerce(value, &ret_ty, span),
                None => self.default_val(&ret_ty, span),
            };
            self.emit_store(slot, value, span);
        }
        self.exit_arenas(arenas, span);
        self.set_term(self.cur_bb, Terminator::Jump(end));
    }
}
