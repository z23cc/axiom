//! `par_for`, `parallel` and `spawn`. The body becomes a worker function that gets the variables of
//! its parent as the words of a context.

use super::*;
use crate::opt::concurrent::{collect_free_vars_expr, collect_free_vars_stmt};
use crate::opt::egraph::{collect_stmt_mutated_vars, MutatedVars};
use crate::verify::check::parse_channel_elem_ty;

type Env = BTreeMap<String, VarSlot>;

/// A variable of the parent that a worker uses. The worker always has a slot of its own for it.
struct Capture {
    name: String,
    ty: TypeExpr,
    /// The word is the address of a copy, not the value.
    by_address: bool,
}

struct Worker {
    ssa: SsaFn,
    extra: Vec<SsaFn>,
    /// The body has a `return`, or a `break` or `continue` of a loop around it.
    leaves: bool,
}

/// The variables that a statement changes.
struct Changed<'e> {
    names: BTreeSet<String>,
    env: &'e Env,
}

impl MutatedVars for Changed<'_> {
    fn rebound(&mut self, name: &str) {
        self.names.insert(name.to_string());
    }

    fn changed_in_place(&mut self, name: &str) {
        self.rebound(name);
    }

    fn is_channel(&self, name: &str) -> bool {
        self.env.get(name).is_some_and(
            |slot| matches!(&slot.ty, TypeExpr::Named(ty) if parse_channel_elem_ty(ty).is_some()),
        )
    }
}

/// Statements of a `parallel` block that have to run one after another.
struct Branch {
    /// With their position in the block.
    stmts: Vec<(usize, Stmt)>,
    uses: BTreeSet<String>,
    sets: BTreeSet<String>,
}

impl Branch {
    fn of(position: usize, stmt: Stmt, env: &Env) -> Self {
        let (mut bound, mut uses) = (BTreeSet::new(), BTreeSet::new());
        collect_free_vars_stmt(&stmt, &mut bound, &mut uses);
        let mut changed = Changed {
            names: BTreeSet::new(),
            env,
        };
        collect_stmt_mutated_vars(&stmt, &mut changed);
        let mut sets: BTreeSet<String> = changed.names.intersection(&uses).cloned().collect();
        sets.extend(bound.iter().cloned());
        uses.extend(bound);
        let stmts = vec![(position, stmt)];
        Self { stmts, uses, sets }
    }

    fn depends_on(&self, other: &Self) -> bool {
        !self.uses.is_disjoint(&other.sets) || !self.sets.is_disjoint(&other.uses)
    }

    fn join(&mut self, other: Self) {
        self.stmts.extend(other.stmts);
        self.stmts.sort_by_key(|(position, _)| *position);
        self.uses.extend(other.uses);
        self.sets.extend(other.sets);
    }

    /// The value at the end of the block is one more statement.
    fn all(block: &Block, env: &Env) -> Vec<Self> {
        let tail = block.tail.as_ref().map(|value| Stmt::ExprStmt {
            expr: value.as_ref().clone(),
            span: value.span(),
        });
        let mut branches: Vec<Self> = Vec::new();
        for (position, stmt) in block.stmts.iter().cloned().chain(tail).enumerate() {
            let mut branch = Self::of(position, stmt, env);
            let (related, rest) = branches
                .into_iter()
                .partition::<Vec<_>, _>(|other| branch.depends_on(other));
            related.into_iter().for_each(|other| branch.join(other));
            branches = rest;
            branches.push(branch);
        }
        branches.sort_by_key(|branch| branch.stmts[0].0);
        branches
    }
}

fn vars_of_block(block: &Block) -> BTreeSet<String> {
    let (mut bound, mut uses) = (BTreeSet::new(), BTreeSet::new());
    for stmt in &block.stmts {
        collect_free_vars_stmt(stmt, &mut bound, &mut uses);
    }
    if let Some(tail) = &block.tail {
        collect_free_vars_expr(tail, &bound, &mut uses);
    }
    uses
}

impl<'m, 'c> FullLowerCtx<'m, 'c> {
    pub(super) fn lower_parallel(
        &mut self,
        body: &Block,
        span: Span,
        env: &mut Env,
    ) -> Result<bool, String> {
        if !self.module.one_thread {
            let branches = Branch::all(body, env);
            if branches.len() >= 2 && self.lower_branches(&branches, span, env)? {
                return Ok(false);
            }
        }
        let (terminated, _) = self.lower_block(body, &mut env.clone())?;
        Ok(terminated)
    }

    /// Returns false, and lowers nothing, if a branch can leave the block. The block then runs in
    /// order.
    fn lower_branches(
        &mut self,
        branches: &[Branch],
        span: Span,
        env: &Env,
    ) -> Result<bool, String> {
        let all = |names: fn(&Branch) -> &BTreeSet<String>| -> BTreeSet<String> {
            branches.iter().flat_map(names).cloned().collect()
        };
        let sets = all(|branch| &branch.sets);
        let captures = self.captures(env, &all(|branch| &branch.uses), &sets);
        let mut workers = Vec::with_capacity(branches.len());
        for branch in branches {
            let block = Block {
                stmts: branch.stmts.iter().map(|(_, stmt)| stmt.clone()).collect(),
                tail: None,
                span,
            };
            let worker = self.build_worker(
                SsaWorkerKind::ParTask,
                &captures,
                (&branch.uses, &branch.sets),
                span,
                |sub, env, _| sub.lower_block(&block, env).map(|_| ()),
            )?;
            if worker.leaves {
                return Ok(false);
            }
            workers.push(worker);
        }
        let words = self.capture_words(&captures, env, span);
        let mut names = Vec::with_capacity(workers.len());
        for worker in workers {
            names.push(worker.ssa.name.clone());
            self.add_worker(worker);
        }
        let call = SsaOp::ParallelCall {
            workers: names,
            captures: words.clone(),
        };
        self.emit_ty(TypeExpr::Unit, call, span);
        for (capture, &word) in captures.iter().zip(&words) {
            if sets.contains(&capture.name) {
                let val = self.emit_load(word, &capture.ty, span);
                self.emit_store(env[&capture.name].ptr, val, span);
            }
        }
        Ok(true)
    }

    pub(super) fn lower_par_for(&mut self, stmt: &Stmt, env: &mut Env) -> Result<(), String> {
        let Stmt::ParFor {
            var,
            start,
            end,
            reduce,
            body,
            span,
        } = stmt
        else {
            return Err("ssa lower: not a `par_for`".into());
        };
        let span = *span;
        let start = self.lower_expr(start, env)?;
        let end = self.lower_expr(end, env)?;
        let start = self.coerce(start, &TypeExpr::U64, span);
        let end = self.coerce(end, &TypeExpr::U64, span);

        let total = reduce.as_ref();
        let total = total.map(|reduce| self.reduction_of(reduce, env, span));
        let total = total.transpose()?;
        if self.module.one_thread {
            let around = self.totals.len();
            self.totals.extend(reduce.clone());
            self.lower_turns_in_place(var, (start, end), total, body, env, span)?;
            self.totals.truncate(around);
            return Ok(());
        }
        let mut uses = vars_of_block(body);
        uses.remove(var);
        let mut shared = Vec::new();
        if let (Some((name, _)), Some(total)) = (reduce, &total) {
            uses.remove(name);
            shared = self.shared_words(total, span);
        }
        let captures = self.captures(env, &uses, &BTreeSet::new());
        let worker = self.build_worker(
            SsaWorkerKind::ParFor,
            &captures,
            (&uses, &BTreeSet::new()),
            span,
            |sub, wenv, params| {
                let &[lo, hi, ctx_ptr] = params else {
                    return Err("ssa lower: a `par_for` worker has three parameters".into());
                };
                sub.totals.extend(reduce.clone());
                sub.reduction = total.as_ref().map(|total| sub.empty_part(total, span));
                sub.lower_chunk(var, (lo, hi), body, wenv, span)?;
                if let Some(part) = sub.reduction.take() {
                    let slots = captures.len()..captures.len() + shared.len();
                    let slots: Vec<ValueId> =
                        slots.map(|idx| sub.load_word(ctx_ptr, idx, span)).collect();
                    sub.publish_part(&part, &slots, span);
                }
                Ok(())
            },
        )?;
        let mut words = self.capture_words(&captures, env, span);
        words.extend(&shared);
        let call = SsaOp::ParForCall {
            start,
            end,
            worker: worker.ssa.name.clone(),
            captures: words,
        };
        self.add_worker(worker);
        self.emit_ty(TypeExpr::Unit, call, span);
        if let Some(total) = total {
            self.take_parts(&total, &shared, span);
            self.store_total(&total, env, span);
        }
        Ok(())
    }

    fn lower_turns_in_place(
        &mut self,
        var: &str,
        turns: (ValueId, ValueId),
        total: Option<Reduction>,
        body: &Block,
        env: &Env,
        span: Span,
    ) -> Result<(), String> {
        let mut inner = env.clone();
        if let Some(total) = &total {
            inner.remove(&total.name);
        }
        let outer = std::mem::replace(&mut self.reduction, total);
        let loops = std::mem::take(&mut self.loop_stack);
        self.lower_chunk(var, turns, body, &mut inner, span)?;
        self.loop_stack = loops;
        if let Some(total) = std::mem::replace(&mut self.reduction, outer) {
            self.store_total(&total, env, span);
        }
        Ok(())
    }

    /// The turns `lo..hi` of a `par_for`.
    fn lower_chunk(
        &mut self,
        var: &str,
        (lo, hi): (ValueId, ValueId),
        body: &Block,
        env: &mut Env,
        span: Span,
    ) -> Result<(), String> {
        let turn = self.new_slot(&TypeExpr::U64, lo, span);
        let cond_bb = self.new_block("pf_cond");
        let body_bb = self.new_block("pf_body");
        let end_bb = self.new_block("pf_end");
        self.set_term(self.cur_bb, Terminator::Jump(cond_bb));

        self.cur_bb = cond_bb;
        let lhs = self.emit_load(turn, &TypeExpr::U64, span);
        let more = SsaOp::BinOp {
            op: BinOp::Lt,
            lhs,
            rhs: hi,
        };
        let cond = self.emit_ty(TypeExpr::Bool, more, span);
        let branch = Terminator::Branch {
            cond,
            then_bb: body_bb,
            else_bb: end_bb,
        };
        self.set_term(self.cur_bb, branch);

        self.cur_bb = body_bb;
        let ty = TypeExpr::U64;
        env.insert(var.to_string(), VarSlot { ptr: turn, ty });
        let step_bb = self.new_block("pf_step");
        let outer_turn = self.turn.replace((step_bb, self.arena_depth));
        self.lower_block(body, env)?;
        self.turn = outer_turn;
        if !self.is_terminated(self.cur_bb) {
            self.set_term(self.cur_bb, Terminator::Jump(step_bb));
        }

        self.cur_bb = step_bb;
        let lhs = self.emit_load(turn, &TypeExpr::U64, span);
        let rhs = self.emit_ty(TypeExpr::U64, SsaOp::ConstInt(1), span);
        let next = SsaOp::BinOp {
            op: BinOp::WrapAdd,
            lhs,
            rhs,
        };
        let next = self.emit_ty(TypeExpr::U64, next, span);
        self.emit_store(turn, next, span);
        self.set_term(self.cur_bb, Terminator::Jump(cond_bb));
        self.cur_bb = end_bb;
        Ok(())
    }

    pub(super) fn lower_spawn(
        &mut self,
        body: &Block,
        span: Span,
        env: &Env,
    ) -> Result<(), String> {
        let uses = vars_of_block(body);
        let mut captures = self.captures(env, &uses, &BTreeSet::new());
        // The task can outlive the frame of its parent.
        captures.retain(|capture| !capture.by_address);
        let sets = &uses;
        let worker = self.build_worker(
            SsaWorkerKind::Spawn,
            &captures,
            (&uses, sets),
            span,
            |sub, env, params| {
                if !captures.is_empty() {
                    let free = SsaOp::RuntimeCall {
                        callee: "free".into(),
                        args: vec![(ParamMode::Read, params[0])],
                    };
                    sub.emit_ty(TypeExpr::Unit, free, span);
                }
                sub.lower_block(body, env).map(|_| ())
            },
        )?;
        let call = SsaOp::SpawnCall {
            worker: worker.ssa.name.clone(),
            captures: self.capture_words(&captures, env, span),
        };
        self.add_worker(worker);
        self.emit_ty(TypeExpr::Unit, call, span);
        Ok(())
    }

    fn captures(
        &self,
        env: &Env,
        uses: &BTreeSet<String>,
        sets: &BTreeSet<String>,
    ) -> Vec<Capture> {
        let used = env.iter().filter(|(name, _)| uses.contains(*name));
        used.map(|(name, slot)| Capture {
            name: name.clone(),
            ty: slot.ty.clone(),
            by_address: sets.contains(name) || !self.is_capturable_ty(&slot.ty),
        })
        .collect()
    }

    /// The copies keep the slots of the parent free for promotion to registers.
    fn capture_words(&mut self, captures: &[Capture], env: &Env, span: Span) -> Vec<ValueId> {
        let mut words = Vec::with_capacity(captures.len());
        for capture in captures {
            let val = self.emit_load(env[&capture.name].ptr, &capture.ty, span);
            words.push(if capture.by_address {
                self.new_slot(&capture.ty, val, span)
            } else {
                val
            });
        }
        words
    }

    pub(super) fn new_slot(&mut self, ty: &TypeExpr, val: ValueId, span: Span) -> ValueId {
        let slot = self.emit_alloca(ty, span);
        self.emit_store(slot, val, span);
        slot
    }

    fn load_word(&mut self, ctx_ptr: ValueId, idx: usize, span: Span) -> ValueId {
        let ty = TypeExpr::Named("__slot".into());
        let load = SsaOp::CtxLoad {
            ctx_ptr,
            idx,
            ty: ty.clone(),
        };
        self.emit_ty(ty, load, span)
    }

    fn add_worker(&mut self, worker: Worker) {
        self.extra_workers.push(worker.ssa);
        self.extra_workers.extend(worker.extra);
    }

    /// `lower` gets the parameters of the worker, the last of which is the context.
    fn build_worker(
        &mut self,
        kind: SsaWorkerKind,
        captures: &[Capture],
        (uses, sets): (&BTreeSet<String>, &BTreeSet<String>),
        span: Span,
        lower: impl FnOnce(&mut FullLowerCtx<'m, '_>, &mut Env, &[ValueId]) -> Result<(), String>,
    ) -> Result<Worker, String> {
        *self.par_counter += 1;
        let (prefix, numbers): (_, &[&str]) = match kind {
            SsaWorkerKind::ParFor => ("parfor", &["lo", "hi"]),
            SsaWorkerKind::ParTask => ("partask", &[]),
            SsaWorkerKind::Spawn => ("spawn", &[]),
        };
        let name = format!("__axiom_{prefix}_{}", *self.par_counter);
        let mut sub = self.worker_ctx(kind);
        let entry = sub.new_block("entry");
        sub.cur_bb = entry;
        let ctx_ty = TypeExpr::Named(CTX.into());
        let number = numbers.iter().map(|name| (*name, TypeExpr::U64));
        let mut params = Vec::new();
        for (nth, (name, ty)) in number.chain([("ctx", ctx_ty)]).enumerate() {
            let val = sub.emit_ty(ty.clone(), SsaOp::Param(nth, name.into()), span);
            params.push((name.to_string(), sub.ssa_ty(&ty), val));
        }
        let vals: Vec<ValueId> = params.iter().map(|(_, _, val)| *val).collect();
        let ctx_ptr = vals[vals.len() - 1];

        let mut env = Env::new();
        let mut results = Vec::new();
        for (idx, capture) in captures.iter().enumerate() {
            if !uses.contains(&capture.name) {
                continue;
            }
            let ty = &capture.ty;
            let val = if capture.by_address {
                let copy = sub.load_word(ctx_ptr, idx, span);
                if sets.contains(&capture.name) {
                    results.push((capture, copy));
                }
                sub.emit_load(copy, ty, span)
            } else {
                let load = SsaOp::CtxLoad {
                    ctx_ptr,
                    idx,
                    ty: ty.clone(),
                };
                sub.emit_ty(ty.clone(), load, span)
            };
            let ptr = sub.new_slot(ty, val, span);
            if !sets.contains(&capture.name) {
                sub.read_only.insert(ptr);
            }
            let ty = ty.clone();
            env.insert(capture.name.clone(), VarSlot { ptr, ty });
        }
        let slots = env.clone();
        lower(&mut sub, &mut env, &vals)?;
        if !sub.is_terminated(sub.cur_bb) {
            for (capture, copy) in results {
                let val = sub.emit_load(slots[&capture.name].ptr, &capture.ty, span);
                sub.emit_store(copy, val, span);
            }
            sub.set_term(sub.cur_bb, Terminator::Return(None));
        }

        let mut ssa = SsaFn {
            name,
            param_modes: vec![ParamMode::Read; params.len()],
            params,
            ret_ty: SsaType::Unit,
            blocks: sub.blocks,
            entry,
            next_val: sub.next_val,
            idom: Vec::new(),
            dom_children: Vec::new(),
            dom_frontiers: Vec::new(),
            region: Region::Block(entry),
            stats: SsaOptStats::default(),
            modified: false,
            has_early_return: false,
            var_types: BTreeMap::new(),
            is_full_ssa: true,
            worker_kind: Some(kind),
        };
        let (extra, leaves) = (sub.extra_workers, sub.leaves);
        ssa.rebuild_cfg_edges();
        ssa.compute_dominators();
        ssa.compute_dominance_frontiers();
        optimize_full_ssa(&mut ssa, &self.module.structs, false);
        Ok(Worker { ssa, extra, leaves })
    }

    fn worker_ctx(&mut self, kind: SsaWorkerKind) -> FullLowerCtx<'m, '_> {
        let mut ctx = FullLowerCtx::new(self.module, self.par_counter, TypeExpr::Unit);
        ctx.worker = Some(kind);
        ctx.totals = self.totals.clone();
        ctx
    }
}
