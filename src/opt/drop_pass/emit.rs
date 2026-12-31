//! Rewrites the statements of a block so that each owner in it is dropped once: at the end of its
//! statement, at the end of the block, or at a jump out of the block.

use super::*;
use crate::opt::operands::is_constant;

/// No variable has these names. In `Scope::outer` they are before the owners that were made since
/// the start of the body of a loop. A `return` in the body of a `par_for` only ends the turn.
const LOOP_BODY: &str = "";
const PARALLEL_TURN: &str = "par_for";

/// A variable that has to drop its value, and the place that made it.
pub(super) type Owner = (String, Span);

#[derive(Default)]
pub(super) struct Counts {
    /// The number in the last new name.
    pub(super) names: usize,
    pub(super) inserted: usize,
    pub(super) moves_tracked: usize,
}

/// One run of the pass over a function.
pub(super) struct Pass<'a> {
    pub(super) ip: &'a InterprocInfo,
    pub(super) params: &'a [Param],
    pub(super) counts: &'a mut Counts,
}

/// What is known about the variables at one place.
#[derive(Clone, Default)]
pub(super) struct Vars {
    pub(super) kinds: BTreeMap<String, OwnedKind>,
    pub(super) types: BTreeMap<String, TypeExpr>,
    pub(super) borrowed: BTreeSet<String>,
    pub(super) soa_ret: BTreeSet<String>,
    /// The variable that tells at run time whether an owner still has its value.
    pub(super) flags: BTreeMap<String, String>,
}

/// A block while the pass rewrites it.
pub(super) struct Scope<'p, 'a> {
    pub(super) pass: &'p mut Pass<'a>,
    pub(super) vars: Vars,
    /// The new statements.
    pub(super) out: Vec<Stmt>,
    /// The owners that live until the end of the statement.
    pub(super) temps: Vec<Owner>,
    /// The owners that live until the end of the block.
    pub(super) owned: Vec<Owner>,
    /// The owners outside of the block that a jump can leave.
    pub(super) outer: Vec<Owner>,
    /// The ones in `owned` whose value goes to the expression that reads them.
    pub(super) in_transit: BTreeSet<String>,
    /// The variables whose value leaves the block, which does not drop them.
    escaped: BTreeSet<String>,
    readers: BTreeMap<String, String>,
    /// The variables that lose their value on some paths only.
    cond_moved: BTreeSet<String>,
    seen: BTreeSet<String>,
}

/// The part of `outer` that a jump leaves which goes to the last of these `marks`.
fn owners_since<'o>(outer: &'o [Owner], marks: &[&str]) -> Option<&'o [Owner]> {
    let mark = (outer.iter()).rposition(|(name, _)| marks.contains(&name.as_str()))?;
    Some(&outer[mark + 1..])
}

/// Drops what a function with these parameters owns.
pub(super) fn process_body(pass: &mut Pass, body: &mut Block, vars: Vars, params: Vec<Owner>) {
    process_block(pass, body, false, vars, params, Vec::new());
}

pub(super) fn process_block(
    pass: &mut Pass,
    blk: &mut Block,
    is_value_branch: bool,
    vars: Vars,
    initial_owned: Vec<Owner>,
    outer: Vec<Owner>,
) {
    let ip = pass.ip;
    let stmts = std::mem::take(&mut blk.stmts);
    blk.stmts = bind_loop_vecs(stmts, ip, &mut pass.counts.names);
    // The block can declare the container that something in it moves into.
    let mut merged;
    let types = if ip.handles.types.is_empty() {
        &vars.types
    } else {
        merged = ip.handles.types.clone();
        merged.extend(vars.types.clone());
        &merged
    };
    let mut cond_moved = BTreeSet::new();
    // A variable that gets a new value after a move has something to drop again.
    collect_any_moved_in_block(blk, ip, types, &mut cond_moved);
    let readers = borrowing_readers(blk, ip, types, &cond_moved);
    cond_moved.retain(|name| ip.handles.replaced.contains(name));
    collect_cond_moved_in_block(blk, ip, types, false, false, &mut cond_moved);
    let mut escaped = BTreeSet::new();
    collect_escaped_in_block(blk, ip, types, true, &cond_moved, &mut escaped);
    escaped.extend(collect_viewed_outside(blk, ip, &vars.types, &initial_owned));

    let stmts_terminate = stmts_always_terminate(&blk.stmts);
    let mut scope = Scope {
        pass,
        vars,
        out: Vec::with_capacity(blk.stmts.len() + 4),
        temps: Vec::new(),
        owned: Vec::new(),
        outer,
        in_transit: BTreeSet::new(),
        escaped,
        readers,
        cond_moved,
        seen: BTreeSet::new(),
    };
    for (name, span) in initial_owned {
        if !scope.escapes(&name) && scope.seen.insert(name.clone()) {
            if scope.cond_moved.contains(&name) {
                let flag = scope.new_flag(&name);
                scope.out.push(flag_stmt(flag, true, span));
            }
            scope.owned.push((name, span));
        }
    }
    let mut groups = 0usize;
    for stmt in std::mem::take(&mut blk.stmts) {
        if let Some(start) = marker(&stmt) {
            if start {
                groups += 1;
            } else {
                groups -= 1;
                if groups == 0 {
                    scope.end_temps();
                }
            }
            continue;
        }
        scope.stmt(stmt);
        if groups == 0 {
            scope.end_temps();
        }
    }
    // A tail that always leaves still has to drop the owners at its `return`s.
    if !stmts_terminate {
        scope.tail(blk, is_value_branch);
    }
    blk.stmts = scope.out;
}

pub(super) fn flag_stmt(flag: String, live: bool, span: Span) -> Stmt {
    Stmt::Let {
        mutable: true,
        name: flag,
        ty: Some(TypeExpr::Bool),
        value: Expr::BoolLit(live, span),
        span,
    }
}

impl Scope<'_, '_> {
    pub(super) fn new_name(&mut self, prefix: &str) -> String {
        self.pass.counts.names += 1;
        format!("{prefix}{}", self.pass.counts.names)
    }

    /// Whether nobody may drop the variable, because somebody else has its value.
    fn escapes(&self, name: &str) -> bool {
        self.escaped.contains(name)
    }

    /// A new flag for `owner`. The caller declares it.
    pub(super) fn new_flag(&mut self, owner: &str) -> String {
        let flag = self.new_name(&format!("__ax_live_{owner}_"));
        self.vars.flags.insert(owner.into(), flag.clone());
        flag
    }

    /// A flag for `owner`, which gets its value from `value`. Only some of the branches of `value`
    /// give a value that the owner has to drop, and these set the flag.
    pub(super) fn flag_from_branches(&mut self, owner: &str, value: &mut Expr, span: Span) {
        let flag = self.new_flag(owner);
        self.out.push(flag_stmt(flag.clone(), false, span));
        let Vars {
            types,
            borrowed,
            soa_ret,
            ..
        } = &self.vars;
        mark_owned_arms_set_flag_expr(value, &flag, types, borrowed, soa_ret, self.pass.ip);
    }

    /// The type of the new value that `e` gives, if somebody has to drop it.
    pub(super) fn ctor(
        &self,
        e: &Expr,
        ty: Option<&TypeExpr>,
    ) -> Option<(TypeExpr, OwnedKind, Provenance)> {
        let Vars {
            types,
            borrowed,
            soa_ret,
            ..
        } = &self.vars;
        infer_owned_ctor(e, ty, types, borrowed, soa_ret, self.pass.ip)
    }

    pub(super) fn ty(&self, e: &Expr) -> Option<TypeExpr> {
        infer_expr_type(e, None, &self.vars.types, &self.vars.soa_ret, self.pass.ip)
    }

    /// All owners that a jump out of a branch at this place leaves.
    fn live(&self) -> Vec<Owner> {
        let here = self.owned.iter().chain(&self.temps);
        self.outer.iter().chain(here).cloned().collect()
    }

    /// Rewrites the blocks in `e`, and ends the ownership of the variables that `e` moves.
    pub(super) fn eval(&mut self, e: &mut Expr, match_is_value: bool, span: Span) {
        self.clear_flags_in_arms(e);
        let mut moved = BTreeSet::new();
        collect_moved_in_expr(e, self.pass.ip, &self.vars.types, &mut moved);
        let mut used = BTreeSet::new();
        collect_all_vars_in_expr(e, &mut used);
        moved.extend(self.in_transit.intersection(&used).cloned());
        self.in_transit.retain(|name| !used.contains(name));

        let (vars, live) = (&self.vars, self.live());
        let pass = &mut *self.pass;
        visit_expr_blocks(e, match_is_value, &mut |blk, is_value, bound| {
            let (mut vars, live) = (vars.clone(), live.clone());
            if let Some((pattern, scrutinee)) = bound {
                let Vars {
                    types, borrowed, ..
                } = &mut vars;
                bind_pattern(pattern, scrutinee, types, borrowed, pass.ip);
            }
            process_block(pass, blk, is_value, vars, Vec::new(), live);
        });
        for name in &moved {
            self.disarm(name, span);
        }
    }

    /// Ends the ownership of a variable.
    fn disarm(&mut self, name: &str, span: Span) {
        if let Some(flag) = self.vars.flags.get(name) {
            self.out.push(make_clear_flag_stmt(flag, span));
        } else {
            // The scope that owns it still drops it, and only a flag can tell that scope.
            assert!(
                !self.outer.iter().any(|(owner, _)| owner == name),
                "a nested block moves `{name}`, which has no drop flag"
            );
        }
        // Its flag tells whether a new value came after this one.
        let stays = self.pass.ip.handles.replaced.contains(name);
        for live in [&mut self.owned, &mut self.outer, &mut self.temps] {
            let moved = live.iter().filter(|(owner, _)| owner == name).count();
            self.pass.counts.moves_tracked += moved;
            if !stays {
                live.retain(|(owner, _)| owner != name);
            }
        }
    }

    /// Rewrites a block that is a part of a statement.
    fn inner(&mut self, blk: &mut Block, vars: Vars, mark: Option<Owner>) {
        let mut live = self.live();
        live.extend(mark);
        process_block(self.pass, blk, false, vars, Vec::new(), live);
    }

    pub(super) fn drop_owner(&mut self, (name, span): &Owner) {
        let Vars { kinds, flags, .. } = &self.vars;
        let drop = make_guarded_drop_stmt(name, *span, kinds, flags, self.pass.ip);
        self.out.push(drop);
        self.pass.counts.inserted += 1;
    }

    /// Drops the owners that live until the end of the statement.
    pub(super) fn end_temps(&mut self) {
        self.end_temps_since(0);
    }

    /// Drops the owners in `temps` from `first` on.
    fn end_temps_since(&mut self, first: usize) {
        for owner in self.temps.split_off(first).iter().rev() {
            self.drop_owner(owner);
        }
    }

    /// The owners to drop on a jump out of the block, the last made first. `outer` are the ones
    /// outside of the block that the jump leaves, and `returned` goes to the caller.
    fn owners_left(&self, outer: &[Owner], returned: Option<&str>) -> Vec<Owner> {
        let is_owner =
            |name: &str| name != LOOP_BODY && name != PARALLEL_TURN && !self.escapes(name);
        let outer = outer.iter().rev().filter(|(name, _)| is_owner(name));
        let owners = (self.owned.iter().rev().chain(outer))
            .filter(|(name, _)| returned != Some(name.as_str()));
        self.temps.iter().rev().chain(owners).cloned().collect()
    }

    /// Whether the argument, once evaluated, can outlive this function's owners.
    ///
    /// Text can, wherever it comes from. The text that a program holds never lies in the storage
    /// of a container: each method that gives text out of a `StrBuf` or a map key copies it, a
    /// vector or a map value only points to its text, and `axiom_strbuf_borrow_str` stays inside
    /// one call. A new method that gives out text has to keep this.
    fn independent_arg(&self, value: &Expr) -> bool {
        let ip = self.pass.ip;
        if is_constant(value) {
            return true;
        }
        // Parameter names are unique after alpha renaming. A borrowed parameter
        // still belongs to the caller unless its binding has been replaced.
        if let Expr::Var(name, _) = peel_transparent(value) {
            if !ip.handles.replaced.contains(name)
                && self
                    .pass
                    .params
                    .iter()
                    .any(|p| p.name == *name && p.mode != ParamMode::Take)
            {
                return true;
            }
        }
        let types = &ip.declared_types;
        self.ty(value).is_some_and(|ty| {
            !types.has_part(&ty, &|part| {
                matches!(part, TypeExpr::Fn { .. })
                    || types.is_container(part)
                    || ip.kind_from_type(part).is_some()
            })
        })
    }

    fn save_before_drop(&mut self, value: &mut Expr, prefix: &str, span: Span) {
        let name = self.new_name(prefix);
        let expr = std::mem::replace(value, Expr::Var(name.clone(), span));
        self.define(&name, None, expr, span);
    }

    /// Only the call itself can wait, and only when it cannot see a released
    /// value or a user destructor. A mutable place must stay a place.
    fn prepare_tail_call(&mut self, value: &mut Expr, owners: &[Owner], prefix: &str) -> bool {
        let Expr::Call { callee, args, .. } = value else {
            return false;
        };
        let ip = self.pass.ip;
        let independent = |arg: &CallArg| {
            (arg.mode != ParamMode::Mut || matches!(arg.expr, Expr::Var(..)))
                && self.independent_arg(&arg.expr)
        };
        let invisible = |(name, _): &Owner| {
            self.vars
                .types
                .get(name)
                .is_some_and(|ty| !ip.declared_types.has_custom_drop(ty))
        };
        if !ip.fn_names.contains(callee)
            || !args.iter().all(independent)
            || !owners.iter().all(invisible)
        {
            return false;
        }
        // Read arguments left to right, including a variable that a later
        // argument can reassign. The blocks inside them were processed by eval.
        for arg in args {
            let ready = match &arg.expr {
                Expr::Var(name, _) => {
                    arg.mode == ParamMode::Mut || !ip.handles.replaced.contains(name)
                }
                expr => is_constant(expr),
            };
            if !ready {
                self.save_before_drop(&mut arg.expr, prefix, arg.span);
            }
        }
        true
    }

    fn leave(&mut self, value: Option<&mut Expr>, owners: &[Owner], prefix: &str, span: Span) {
        if let Some(value) = value {
            if !owners.is_empty()
                && !is_constant(value)
                && !self.prepare_tail_call(value, owners, prefix)
            {
                self.save_before_drop(value, prefix, span);
            }
        }
        for owner in owners {
            self.drop_owner(owner);
        }
    }

    /// Lowering an operand to a block does not shorten the life of the
    /// temporaries in its prefix. These names belong only to the expansion.
    pub(super) fn fragment(&mut self, stmt: Stmt) {
        let name = match &stmt {
            Stmt::Let { name, .. } => Some(name.clone()),
            _ => None,
        };
        self.stmt(stmt);
        if let Some(name) = name {
            if let Some(at) = self.owned.iter().rposition(|(n, _)| n == &name) {
                self.temps.push(self.owned.remove(at));
            }
        }
    }

    /// Moves the statements of a block that a pass made in front of the statement, which evaluates
    /// `e` first and once. Their drops are in the block by now, so it has no use any more, and the
    /// optimizer finds the same code as without it.
    fn open_block(&mut self, e: &mut Expr) {
        while let Some(block) = e.own_block() {
            self.out.append(&mut block.stmts);
            let value = block.tail.take().expect("the block has a value");
            *e = *value;
        }
    }

    fn stmt(&mut self, mut stmt: Stmt) {
        let loop_mark = match stmt {
            Stmt::ParFor { .. } => PARALLEL_TURN,
            _ => LOOP_BODY,
        };
        match &mut stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                let then = self.let_value(name, ty.as_ref(), value, *span);
                self.out.push(stmt);
                self.out.extend(then);
                return;
            }
            Stmt::ExprStmt { expr, span } => {
                let span = *span;
                self.hoist(expr);
                let Some((ty, kind, prov)) = self.ctor(expr, None) else {
                    self.eval(expr, false, span);
                    self.out.push(stmt);
                    return;
                };
                // Nobody uses the new value.
                let name = self.new_name("__ax_tmp_");
                if prov == Provenance::Mixed {
                    self.flag_from_branches(&name, expr, span);
                }
                self.eval(expr, true, span);
                self.out.push(Stmt::Let {
                    mutable: false,
                    name: name.clone(),
                    ty: Some(ty.clone()),
                    value: std::mem::replace(expr, Expr::UnitLit(span)),
                    span,
                });
                self.vars.kinds.insert(name.clone(), kind);
                self.vars.types.insert(name.clone(), ty);
                self.drop_owner(&(name, span));
                return;
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                if let LValue::Var(name, _) = target {
                    let ty = self.vars.types.get(name);
                    if ty.is_some_and(|ty| self.pass.ip.counts_owners(ty)) {
                        self.replace(name, value, *span);
                        return;
                    }
                }
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    self.hoist_in_order(key, value);
                    self.eval(key, true, *span);
                } else {
                    self.hoist(value);
                }
                self.eval(value, true, *span);
                self.out.push(stmt);
                return;
            }
            Stmt::Return { value, span }
            | Stmt::Fail {
                message: value,
                span,
                ..
            } => {
                if let Some(value) = value.as_mut() {
                    self.hoist(value);
                    self.eval(value, true, *span);
                }
                let returned = value
                    .as_ref()
                    .and_then(|value| match peel_transparent(value) {
                        Expr::Var(name, _) => Some(name.as_str()),
                        _ => None,
                    });
                let outer = owners_since(&self.outer, &[PARALLEL_TURN]).unwrap_or(&self.outer);
                let owners = self.owners_left(outer, returned);
                self.temps.clear();
                self.leave(value.as_mut(), &owners, "__ax_drop_ret_", *span);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                span,
            } => {
                self.condition(cond);
                self.eval(cond, true, *span);
                self.open_block(cond);
                self.inner(then_blk, self.vars.clone(), None);
                if let Some(else_blk) = else_blk {
                    self.inner(else_blk, self.vars.clone(), None);
                }
            }
            Stmt::While {
                cond, body, span, ..
            } => {
                self.condition(cond);
                self.eval(cond, true, *span);
                self.inner(body, self.vars.clone(), Some((loop_mark.into(), *span)));
            }
            Stmt::ForIn {
                var,
                iter,
                body,
                span,
                ..
            } => {
                self.eval(iter, true, *span);
                let mut vars = self.vars.clone();
                if let Some(TypeExpr::Named(of)) = self.ty(iter) {
                    if let Some(elem) = of.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                        let elem = TypeExpr::Named(elem.trim().to_string());
                        vars.types.insert(var.clone(), elem);
                    }
                }
                vars.borrowed.insert(var.clone());
                self.inner(body, vars, Some((loop_mark.into(), *span)));
            }
            Stmt::ForRange {
                start,
                end,
                body,
                span,
                ..
            }
            | Stmt::ParFor {
                start,
                end,
                body,
                span,
                ..
            } => {
                // A pipeline puts its loop into the statement that reads the result.
                let of_statement = self.temps.len();
                let needs_place = |e: &mut Expr| self.needs_place(e) || self.changes_owners(e);
                if needs_place(start) || needs_place(end) {
                    for bound in [&mut *start, &mut *end] {
                        let bind = bind_loop_input(bound, &mut self.pass.counts.names);
                        self.stmt(bind);
                    }
                } else {
                    self.split_short_circuits(start);
                    self.split_short_circuits(end);
                }
                self.end_temps_since(of_statement);
                self.eval(start, true, *span);
                self.eval(end, true, *span);
                self.open_block(start);
                if is_constant(start) || matches!(start, Expr::Var(..)) {
                    self.open_block(end);
                }
                self.inner(body, self.vars.clone(), Some((loop_mark.into(), *span)));
            }
            Stmt::Spawn { body, span } => self.spawn(body, *span),
            Stmt::Parallel { body, .. } | Stmt::Arena { body, .. } => {
                self.inner(body, self.vars.clone(), None);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {
                let marks = [LOOP_BODY, PARALLEL_TURN];
                let in_loop = owners_since(&self.outer, &marks).unwrap_or_default();
                for owner in self.owners_left(in_loop, None) {
                    self.drop_owner(&owner);
                }
                self.owned.clear();
            }
        }
        self.out.push(stmt);
    }

    /// Rewrites the value of `let name: ty = value`, and gives `name` its owner. Returns what has to
    /// follow the statement.
    fn let_value(
        &mut self,
        name: &str,
        ty: Option<&TypeExpr>,
        value: &mut Expr,
        span: Span,
    ) -> Vec<Stmt> {
        self.hoist(value);
        let is_soa_read = is_soa_read_binding(name);
        let mut ctor = if is_soa_read {
            None
        } else {
            self.ctor(value, ty)
        };
        let var_ty = ty.cloned().or_else(|| self.ty(value));
        let borrows = ctor.is_none()
            && self.readers.get(name).is_some_and(|owner| {
                !self.escapes(name)
                    && !self.cond_moved.contains(name)
                    && (self
                        .owned
                        .iter()
                        .chain(&self.outer)
                        .any(|(n, _)| n == owner)
                        || self.pass.params.iter().any(|p| &p.name == owner))
            });
        let takes_share =
            !borrows && (self.pass.ip).takes_share(name, var_ty.as_ref(), value, &self.vars.types);
        // A variable for a value in a map has a share of each part of it.
        let is_new = matches!(ctor, Some((_, _, Provenance::Owned)));
        let shares_parts = !borrows && !takes_share && !is_new && {
            matches!(peel_transparent(value), Expr::Var(..)) && ctor.is_none()
                || self.pass.ip.reads_owned_element(value, &self.vars.types)
        };
        if let (None, true, Some(ty)) = (&ctor, takes_share, &var_ty) {
            let kind = self.pass.ip.kind_from_type(ty);
            ctor = kind.map(|kind| (ty.clone(), kind, Provenance::Borrowed));
        }
        if let Some((_, kind, _)) = ctor {
            self.vars.kinds.insert(name.into(), kind);
        }
        let is_mixed =
            matches!(ctor, Some((_, _, Provenance::Mixed))) && (takes_share || !self.escapes(name));
        if is_mixed {
            self.flag_from_branches(name, value, span);
        }
        self.eval(value, true, span);
        if is_returned_soa_vec(ty) {
            self.vars.soa_ret.insert(name.into());
        }
        let var_ty = var_ty.or_else(|| self.ty(value));
        if let Some(ty) = &var_ty {
            self.vars.types.insert(name.into(), ty.clone());
        }
        let mut then = Vec::new();
        if let Expr::Closure { params, body, .. } = value {
            // The closure has a copy of what it reads, which can be moved or replaced later.
            let mut read = BTreeSet::new();
            collect_all_vars_in_expr(body, &mut read);
            read.retain(|name| !params.contains(name));
            for of in read {
                if let Some(ty) = self.vars.types.get(&of).cloned() {
                    let owners = self.own_parts(Expr::Var(of, span), &ty, &mut then);
                    self.owned.extend(owners);
                }
            }
        }
        if let (true, Some(ty)) = (shares_parts, &var_ty) {
            if !is_returned_soa_vec(Some(ty)) {
                let owners = self.own_parts(Expr::Var(name.into(), span), ty, &mut then);
                self.owned.extend(owners);
            }
        }
        if is_soa_read {
            self.vars.borrowed.insert(name.into());
        } else if let Some((ty, _, mut prov)) = ctor {
            if takes_share {
                then.extend(self.own_share(name, prov, span));
                prov = Provenance::Owned;
            }
            self.vars.types.entry(name.into()).or_insert(ty);
            self.vars.borrowed.remove(name);
            if !self.escapes(name) && self.seen.insert(name.into()) {
                if prov == Provenance::Owned && self.cond_moved.contains(name) {
                    let flag = self.new_flag(name);
                    then.push(flag_stmt(flag, true, span));
                }
                self.owned.push((name.into(), span));
            }
        } else if self.provenance(value) == Provenance::Borrowed {
            self.vars.borrowed.insert(name.into());
            // `for x in f().v` reads the vector after this statement, so the temporary that owns
            // it has to live as long as the variable.
            if var_ty.is_none_or(|ty| self.pass.ip.kind_from_type(&ty).is_some()) {
                let owner = projection_root(value);
                if let Some(nth) = self.temps.iter().position(|(temp, _)| Some(temp) == owner) {
                    self.owned.push(self.temps.remove(nth));
                }
            }
        }
        then
    }

    pub(super) fn provenance(&self, e: &Expr) -> Provenance {
        let Vars {
            types,
            borrowed,
            soa_ret,
            ..
        } = &self.vars;
        expr_provenance(e, types, borrowed, soa_ret, self.pass.ip)
    }

    /// The task owns what its body moves. It also has a share of each channel that it uses, so that
    /// the channel lives until the parent and the task are done.
    fn spawn(&mut self, body: &mut Block, span: Span) {
        let mut moved = BTreeSet::new();
        collect_any_moved_in_block(body, self.pass.ip, &self.vars.types, &mut moved);
        let is_live = |name: &String| self.owned.iter().chain(&self.outer).any(|(n, _)| n == name);
        let mut task_owned: Vec<Owner> = (moved.iter())
            .filter(|name| is_live(name) && self.vars.kinds.contains_key(*name))
            .map(|name| (name.clone(), span))
            .collect();
        for name in &moved {
            self.disarm(name, span);
        }
        let mut used = BTreeSet::new();
        collect_all_vars_in_block(body, &mut used);
        for name in used.difference(&moved) {
            let ty = self.vars.types.get(name);
            if ty.and_then(|ty| self.pass.ip.kind_from_type(ty)) == Some(OwnedKind::Channel) {
                self.out.push(make_retain_stmt(name, span));
                task_owned.push((name.clone(), span));
            }
        }
        let mut vars = self.vars.clone();
        vars.flags.clear();
        for (name, _) in &task_owned {
            vars.borrowed.remove(name);
        }
        process_block(self.pass, body, false, vars, task_owned, Vec::new());
    }

    /// Rewrites the value of the block and drops what the block owns.
    fn tail(&mut self, blk: &mut Block, is_value_branch: bool) {
        let ends_with_return = blk.tail.as_deref().is_some_and(expr_always_terminates);
        if let Some(tail) = blk.tail.as_deref_mut() {
            let span = tail.span();
            self.hoist(tail);
            self.eval(tail, true, span);
            // The value of a variable goes to the reader of the block, which now owns it.
            if let (Expr::Var(name, _), false) = (peel_transparent(tail), ends_with_return) {
                if is_value_branch {
                    if let Some(flag) = self.vars.flags.get(name) {
                        self.out.push(make_clear_flag_stmt(flag, span));
                    }
                }
                self.owned.retain(|(owner, _)| owner != name);
            }
        }
        if !ends_with_return {
            let temps = std::mem::take(&mut self.temps);
            let owned = std::mem::take(&mut self.owned);
            let owners: Vec<Owner> = temps
                .into_iter()
                .rev()
                .chain(owned.into_iter().rev())
                .collect();
            self.leave(
                blk.tail.as_deref_mut(),
                &owners,
                "__ax_drop_tail_",
                blk.span,
            );
        }
    }
}
