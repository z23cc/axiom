//! Moves the new owners in an expression into variables, which drop them at the end of the
//! statement. The operands of an expression run from left to right. So an operand that moves out
//! takes the ones on its left along, each into a variable of its own.

use super::*;
use crate::opt::operands::{Role, is_constant, operands};
use crate::opt::walk::{Part, expr_parts, stmt_parts};

/// What an expression does with the new value of an operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    /// It only reads the value. Somebody else has to drop it.
    Reads,
    /// It passes the value on to a new owner, or gives it as its own value.
    Keeps,
    /// It stores a container that has an owner, and becomes one more owner of it.
    Shares,
    /// It can put another value there.
    Changes,
}

pub(super) fn make_retain_stmt(var: &str, span: Span) -> Stmt {
    Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: var.to_string(),
            method: "__retain".into(),
            args: Vec::new(),
            span,
        },
        span,
    }
}

fn make_drop_stmt(
    var: &str,
    span: Span,
    kinds: &BTreeMap<String, OwnedKind>,
    ip: &InterprocInfo,
) -> Stmt {
    if let Some(OwnedKind::Custom(idx)) = kinds.get(var) {
        return Stmt::ExprStmt {
            expr: Expr::Call {
                callee: ip.drop_fn_names[*idx].clone(),
                args: vec![CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::Var(var.into(), span),
                    span,
                }],
                span,
            },
            span,
        };
    }
    Stmt::ExprStmt {
        expr: Expr::MethodCall {
            receiver: var.to_string(),
            method: "__drop".into(),
            args: Vec::new(),
            span,
        },
        span,
    }
}

pub(super) fn make_guarded_drop_stmt(
    var: &str,
    span: Span,
    kinds: &BTreeMap<String, OwnedKind>,
    flags: &BTreeMap<String, String>,
    ip: &InterprocInfo,
) -> Stmt {
    let drop_stmt = make_drop_stmt(var, span, kinds, ip);
    if let Some(flag_name) = flags.get(var) {
        Stmt::If {
            cond: Expr::Var(flag_name.clone(), span),
            then_blk: Block {
                stmts: vec![drop_stmt],
                tail: None,
                span,
            },
            else_blk: None,
            span,
        }
    } else {
        drop_stmt
    }
}

pub(super) fn make_clear_flag_stmt(flag_name: &str, span: Span) -> Stmt {
    Stmt::Assign {
        target: LValue::Var(flag_name.to_string(), span),
        op: AssignOp::Assign,
        value: Expr::BoolLit(false, span),
        span,
    }
}

fn wrap_arm_expr_in_block(expr: &mut Expr, visit: impl FnOnce(&mut Block)) {
    let sp = expr.span();
    let orig = std::mem::replace(expr, Expr::UnitLit(sp));
    let mut blk = Block {
        stmts: Vec::new(),
        tail: Some(Box::new(orig)),
        span: sp,
    };
    visit(&mut blk);
    if blk.stmts.is_empty() {
        *expr = *blk.tail.unwrap();
    } else {
        *expr = inline_block(blk);
    }
}

fn inline_block(then_blk: Block) -> Expr {
    let span = then_blk.span;
    Expr::IfExpr {
        cond: Box::new(Expr::BoolLit(true, span)),
        then_blk,
        else_blk: Block {
            stmts: Vec::new(),
            tail: None,
            span,
        },
        span,
    }
}

/// Visits each block in `expr`, and each arm of a `match` as a block of its own, with the pattern of
/// the arm and the scrutinee.
pub(super) fn visit_expr_blocks(
    expr: &mut Expr,
    match_is_value: bool,
    visit: &mut impl FnMut(&mut Block, bool, Option<(&Pattern, &Expr)>),
) {
    match expr {
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            visit_expr_blocks(cond, true, visit);
            visit(then_blk, true, None);
            visit(else_blk, true, None);
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            visit_expr_blocks(scrutinee, true, visit);
            for arm in arms {
                let bound = Some((&arm.pattern, &**scrutinee));
                if let Some(g) = &mut arm.guard {
                    wrap_arm_expr_in_block(g, |blk| visit(blk, false, bound));
                }
                wrap_arm_expr_in_block(&mut arm.body, |blk| visit(blk, match_is_value, bound));
            }
        }
        Expr::Handle { body, arms, .. } => {
            wrap_arm_expr_in_block(body, |blk| visit(blk, match_is_value, None));
            for arm in arms {
                visit_expr_blocks(&mut arm.body, true, visit);
            }
        }
        Expr::TierRpc { body, .. } => visit(body, match_is_value, None),
        Expr::Old(..) => {}
        Expr::Unary { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. } => visit_expr_blocks(expr, match_is_value, visit),
        _ => {
            for (operand, _) in operands(expr) {
                visit_expr_blocks(operand, true, visit);
            }
        }
    }
}

/// Whether the control flow can leave `e` before `e` has its value.
pub(super) fn can_leave(e: &mut Expr) -> bool {
    matches!(e, Expr::Try { .. })
        || branches_can_leave(e)
        || operands(e).into_iter().any(|(e, _)| can_leave(e))
}

fn branches_can_leave(e: &mut Expr) -> bool {
    match e {
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => block_can_leave(then_blk) || block_can_leave(else_blk),
        Expr::Match { arms, .. } => arms
            .iter_mut()
            .any(|arm| arm.guard.as_mut().is_some_and(can_leave) || can_leave(&mut arm.body)),
        Expr::Handle { arms, .. } => arms.iter_mut().any(|arm| can_leave(&mut arm.body)),
        Expr::TierRpc { body, .. } => block_can_leave(body),
        _ => false,
    }
}

fn block_can_leave(blk: &mut Block) -> bool {
    let in_stmts = blk.stmts.iter_mut().any(|stmt| match stmt {
        Stmt::Return { .. } | Stmt::Fail { .. } | Stmt::Break(_) | Stmt::Continue(_) => true,
        Stmt::Let { value, .. } | Stmt::ExprStmt { expr: value, .. } => can_leave(value),
        Stmt::Assign { target, value, .. } => {
            let key = match target {
                LValue::TableField { key, .. } | LValue::Index { index: key, .. } => Some(key),
                LValue::Var(..) | LValue::Field { .. } => None,
            };
            key.is_some_and(|key| can_leave(key)) || can_leave(value)
        }
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            can_leave(cond)
                || block_can_leave(then_blk)
                || else_blk.as_mut().is_some_and(block_can_leave)
        }
        Stmt::While { cond, body, .. }
        | Stmt::ForIn {
            iter: cond, body, ..
        } => can_leave(cond) || block_can_leave(body),
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => can_leave(start) || can_leave(end) || block_can_leave(body),
        Stmt::Parallel { body, .. } | Stmt::Arena { body, .. } => block_can_leave(body),
        Stmt::Spawn { .. } => false,
    });
    in_stmts || blk.tail.as_deref_mut().is_some_and(can_leave)
}

/// Whether a statement in `part` gives one of the variables `names` a new value.
fn assigns(part: Part<'_>, names: &BTreeSet<String>) -> bool {
    if names.is_empty() {
        return false;
    }
    let mut found = false;
    match part {
        Part::Expr(e) => expr_parts(e, &mut |part| found = found || assigns(part, names)),
        Part::Block(blk) => {
            for stmt in &mut blk.stmts {
                found = found
                    || matches!(stmt, Stmt::Assign { target: LValue::Var(name, _), .. } if names.contains(name));
                stmt_parts(stmt, &mut |part| found = found || assigns(part, names));
            }
            if let Some(tail) = blk.tail.as_deref_mut() {
                found = found || assigns(Part::Expr(tail), names);
            }
        }
    }
    found
}

/// A place check wraps its operand as `{ let x = operand; assert(...); x }`.
/// The check is local to the expression, but its operand still runs unconditionally
/// and its temporaries belong to the containing statement.
fn checked_operand(e: &mut Expr) -> Option<&mut Expr> {
    let block = e.own_block()?;
    let Expr::Var(result, _) = block.tail.as_deref()? else {
        return None;
    };
    match block.stmts.first_mut()? {
        Stmt::Let { name, value, .. } if name == result => Some(value),
        _ => None,
    }
}

impl Scope<'_, '_> {
    /// What `e` does with each of its operands, in the order of `operands`.
    fn uses(&self, e: &Expr) -> Vec<Use> {
        let ip = self.pass.ip;
        let types = &self.vars.types;
        type Stores<'a> = &'a dyn Fn(usize) -> bool;
        let args = |args: &[CallArg], takes: Option<&Vec<bool>>, stores: Stores, is_send: bool| {
            let use_of = |(nth, arg): (usize, &CallArg)| {
                let takes = takes.is_some_and(|takes| takes.get(nth) == Some(&true));
                if arg.mode == ParamMode::Take || takes {
                    Use::Keeps
                } else if stores(nth) {
                    if !is_send && self.is_shared(&arg.expr) {
                        Use::Shares
                    } else {
                        Use::Keeps
                    }
                } else if arg.mode == ParamMode::Mut {
                    Use::Changes
                } else {
                    Use::Reads
                }
            };
            args.iter().enumerate().map(use_of).collect::<Vec<_>>()
        };
        match e {
            Expr::Call {
                callee, args: list, ..
            } => args(list, ip.fn_take_params.get(callee), &|_| false, false),
            Expr::MethodCall {
                receiver,
                method,
                args: list,
                ..
            } => {
                let of = types.get(receiver);
                let takes = ip
                    .method_take_params(of, method, Some(receiver))
                    .map(|t| &t.args);
                let stores = |nth| is_container_store_arg(of, method, nth, ip);
                args(list, takes, &stores, method == "send")
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args: list,
                ..
            } => {
                let of = self.ty(receiver);
                let takes = ip.method_take_params(of.as_ref(), method, None);
                let receiver = if takes.is_some_and(|t| t.receiver) {
                    Use::Keeps
                } else {
                    Use::Reads
                };
                let mut uses = vec![receiver];
                let stores = |nth| is_container_store_arg(of.as_ref(), method, nth, ip);
                uses.extend(args(
                    list,
                    takes.map(|t| &t.args),
                    &stores,
                    method == "send",
                ));
                uses
            }
            Expr::FieldAccess { .. } | Expr::Match { .. } => vec![Use::Reads],
            Expr::Binary {
                op: BinOp::Eq | BinOp::Ne,
                ..
            } => vec![Use::Reads; 2],
            Expr::Binary { .. } => vec![Use::Keeps; 2],
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                vec![Use::Keeps; fields.len()]
            }
            Expr::VecLit { elems, .. }
                if self
                    .ty(e)
                    .as_ref()
                    .is_some_and(|ty| ip.declared_types.owns_vector_rows(ty)) =>
            {
                elems
                    .iter()
                    .map(|el| {
                        if self.is_shared(el) {
                            Use::Shares
                        } else {
                            Use::Keeps
                        }
                    })
                    .collect()
            }
            Expr::VecLit { elems, .. } => vec![Use::Keeps; elems.len()],
            Expr::FormatStr { parts, .. } => vec![Use::Keeps; parts.len()],
            _ => vec![Use::Keeps],
        }
    }

    /// Whether the pass made this call, to drop or to share its argument.
    fn is_own_call(&self, e: &Expr) -> bool {
        match e {
            Expr::Call { callee, .. } => self.pass.ip.drop_fn_names.contains(callee),
            Expr::MethodCall { method, .. } => matches!(method.as_str(), "__drop" | "__retain"),
            _ => false,
        }
    }

    fn moved_in(&self, e: &Expr) -> BTreeSet<String> {
        let mut moved = BTreeSet::new();
        collect_moved_in_expr(e, self.pass.ip, &self.vars.types, &mut moved);
        moved
    }

    /// Whether `e` makes an owner or ends one. A jump after `e` has other owners to drop than a
    /// jump before it.
    pub(super) fn changes_owners(&self, e: &Expr) -> bool {
        !self.moved_in(e).is_empty() || self.ctor(e, None).is_some()
    }

    /// The number of operands of `e` that need a variable, and what `e` does with its operands.
    /// `None` if nothing in `e` moves out.
    fn to_bind(&self, e: &mut Expr) -> Option<(usize, Vec<Use>)> {
        if self.is_own_call(e) {
            return None;
        }
        let uses = self.uses(e);
        let replaced = self.replaced_operands(e);
        let mut count = replaced.iter().rposition(|found| *found);
        if matches!(e, Expr::MethodCallExpr { .. }) && replaced.first() == Some(&true) {
            // A receiver is read when the method runs, after all arguments.
            count = Some(replaced.len());
        }
        // The flag of a variable is cleared in front of the expression that moves it. So nothing in
        // that expression can leave, or give the variable a new value, which sets the flag.
        let moved = self.moved_in(e);
        let mut owners_changed = false;
        for (nth, (operand, role)) in operands(e).into_iter().enumerate() {
            if role == Role::InPlace {
                continue;
            }
            let is_new = role == Role::Value && self.ctor(operand, None).is_some();
            let moves_out = self.needs_place(operand);
            if (is_new && uses[nth] != Use::Keeps)
                || uses[nth] == Use::Shares
                || (role == Role::Value && uses[nth] == Use::Changes)
                || moves_out
            {
                count = count.max(Some(nth));
            }
            let leaves = (!moved.is_empty() || owners_changed) && can_leave(operand);
            if leaves || assigns(Part::Expr(operand), &moved) {
                count = count.max(Some(nth + 1));
            }
            owners_changed |= role == Role::Value && (moves_out || self.changes_owners(operand));
        }
        if owners_changed && branches_can_leave(e) {
            count = count.max(Some(1));
        }
        count.map(|count| (count, uses))
    }

    /// Only a generated, unconditional prefix can move out of its block.
    /// Stop before the control flow of a pipeline or a nested source block.
    fn prefix(&self, e: &mut Expr) -> Option<usize> {
        let block = e.own_block()?;
        if marker(block.stmts.first()?) != Some(true) {
            return None;
        }
        let result = match block.tail.as_deref() {
            Some(Expr::Var(name, _)) => Some(name),
            _ => None,
        };
        let mut last = None;
        for (index, stmt) in block.stmts.iter_mut().enumerate().skip(1) {
            if marker(stmt).is_some() {
                continue;
            }
            // What the block makes for itself lasts as long as the statement. Its result does not
            // belong to it.
            let (value, makes_owner) = match stmt {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    let is_owner = result != Some(name) && self.ctor(value, ty.as_ref()).is_some();
                    (value, is_owner)
                }
                Stmt::ExprStmt { expr, .. } => (expr, false),
                _ => break,
            };
            if makes_owner || self.needs_place(value) {
                last = Some(index);
            }
        }
        last
    }

    /// Whether something in `e` has to run in front of `e`.
    pub(super) fn needs_place(&self, e: &mut Expr) -> bool {
        self.prefix(e).is_some()
            || checked_operand(e).is_some_and(|value| self.needs_place(value))
            || self.to_bind(e).is_some()
    }

    /// Finish a condition in its own scope, before selecting a branch. Split
    /// short circuits inside that scope so the left side survives the right.
    pub(super) fn condition(&self, cond: &mut Expr) {
        if self.needs_place(cond) || self.changes_owners(cond) {
            let value = std::mem::replace(cond, Expr::UnitLit(cond.span()));
            *cond = value.in_block(Vec::new());
        } else {
            self.split_short_circuits(cond);
        }
    }

    /// Makes an `if` of each `&&` and `||` in `e` whose right side, which does not run every time,
    /// makes or ends an owner, or can leave after the left side did so.
    pub(super) fn split_short_circuits(&self, e: &mut Expr) {
        if let Expr::IfExpr { cond, .. } = e {
            self.condition(cond);
            return;
        }
        for (operand, _) in operands(e) {
            self.split_short_circuits(operand);
        }
        let Expr::Binary { op, lhs, rhs, span } = e else {
            return;
        };
        let needs_order = |e: &mut Expr| self.changes_owners(e) || self.needs_place(e);
        if !matches!(op, BinOp::And | BinOp::Or)
            || !(needs_order(rhs) || (can_leave(rhs) && needs_order(lhs)))
        {
            return;
        }
        let span = *span;
        let take = |e: &mut Box<Expr>| std::mem::replace(e, Box::new(Expr::UnitLit(span)));
        let (cond, rhs) = (take(lhs), take(rhs));
        let known = Box::new(Expr::BoolLit(*op == BinOp::Or, span));
        let (then, otherwise) = match op {
            BinOp::And => (rhs, known),
            _ => (known, rhs),
        };
        let block = |tail| Block {
            stmts: Vec::new(),
            tail: Some(tail),
            span,
        };
        *e = Expr::IfExpr {
            cond,
            then_blk: block(then),
            else_blk: block(otherwise),
            span,
        };
    }

    /// Moves the new owners out of `e` that it only reads.
    pub(super) fn hoist(&mut self, e: &mut Expr) {
        self.split_short_circuits(e);
        self.hoist_operands(e);
    }

    fn hoist_operands(&mut self, e: &mut Expr) {
        if let Some(last) = self.prefix(e) {
            let block = e.own_block().unwrap();
            // A lowered literal inside a pipeline has its own markers. Keep
            // them paired even when only part of the literal needs to move.
            let mut markers = Vec::new();
            for stmt in block.stmts.drain(1..=last) {
                if marker(&stmt).is_some() {
                    markers.push(stmt);
                } else {
                    self.fragment(stmt);
                }
            }
            block.stmts.splice(1..1, markers);
        }
        if let Some(value) = checked_operand(e) {
            self.hoist(value);
        }
        let Some((count, uses)) = self.to_bind(e) else {
            return;
        };
        let any_arm_moves = match e {
            Expr::Match { arms, .. } => {
                (arms.iter()).any(|arm| arm_extracts_owned_variant_field(arm, self.pass.ip))
            }
            _ => false,
        };
        let mut rows = Vec::new();
        let mut named_later = names_after(e);
        let mut replaced = self.replaced_operands(e).into_iter();
        for (nth, (operand, role)) in operands(e).into_iter().enumerate() {
            let named_later = named_later.pop().unwrap_or_default();
            let is_replaced = replaced.next() == Some(true);
            if role == Role::InPlace {
                continue;
            }
            self.hoist_operands(operand);
            if uses[nth] == Use::Shares {
                self.share(operand);
                continue;
            }
            if uses[nth] == Use::Changes {
                if role == Role::Value {
                    let row = self.row_place(operand);
                    self.hoist_changed(operand);
                    if let Some((base, index)) = row {
                        rows.push((base, index, operand.clone()));
                    }
                }
                continue;
            }
            if role == Role::Place {
                continue;
            }
            if is_replaced {
                self.keep(operand);
                continue;
            }
            match self.ctor(operand, None) {
                Some(ctor) if uses[nth] == Use::Reads => {
                    self.hoist_temp(operand, ctor, false, any_arm_moves);
                }
                _ if nth < count => self.bind(operand, uses[nth], &named_later),
                _ => {}
            }
        }
        if !rows.is_empty() {
            // Save the result before the stores, including when the call is a subexpression.
            self.bind(e, Use::Keeps, &BTreeSet::new());
            for (receiver, index, row) in rows {
                let span = row.span();
                let Expr::Var(name, _) = &row else {
                    unreachable!()
                };
                self.out.push(make_retain_stmt(name, span));
                self.out.push(Stmt::ExprStmt {
                    expr: Expr::MethodCall {
                        receiver,
                        method: "set".into(),
                        args: vec![CallArg::read(index), CallArg::read(row)],
                        span,
                    },
                    span,
                });
            }
        }
        if let Expr::MethodCallExpr {
            receiver,
            method,
            args,
            span,
        } = e
            && let Expr::Var(name, _) = receiver.as_ref()
        {
            *e = Expr::MethodCall {
                receiver: name.clone(),
                method: std::mem::take(method),
                args: std::mem::take(args),
                span: *span,
            };
        }
    }

    /// Moves the new owners out of the operands of `x[first] = then`.
    pub(super) fn hoist_in_order(&mut self, first: &mut Expr, then: &mut Expr) {
        self.split_short_circuits(first);
        self.split_short_circuits(then);
        let ends_owners = self.needs_place(first) || self.changes_owners(first);
        self.hoist_operands(first);
        if self.needs_place(then)
            || (ends_owners && can_leave(then))
            || (can_leave(first) && self.changes_owners(then))
        {
            let mut names = BTreeSet::new();
            collect_all_vars_in_expr(then, &mut names);
            self.bind(first, Use::Keeps, &names);
        }
        self.hoist_operands(then);
        if self.is_shared(then) {
            self.bind(first, Use::Keeps, &BTreeSet::new());
            self.share(then);
        }
    }

    // Freeze the index at the read, even when a later argument changes its variable.
    fn row_place(&mut self, operand: &mut Expr) -> Option<(String, Expr)> {
        let (base, index) = match operand {
            Expr::TableIndex { table, key, .. } => (table, key.as_mut()),
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if method == "get" && args.len() == 1 => (receiver, &mut args[0].expr),
            _ => return None,
        };
        if !self
            .pass
            .ip
            .declared_types
            .owns_vector_rows(self.vars.types.get(base)?)
        {
            return None;
        }
        self.bind(index, Use::Reads, &BTreeSet::new());
        // A later argument can rebind the outer variable. The row still
        // belongs to the vector we read, which must live through the store.
        if self.pass.ip.handles.replaced.contains(base) {
            let mut saved = Expr::Var(base.clone(), index.span());
            self.keep(&mut saved);
            if let Expr::Var(name, _) = saved {
                *base = name;
            }
        }
        Some((base.clone(), index.clone()))
    }

    /// Puts a `mut` argument that has no variable into one. The function that gets it can replace a
    /// container, so the variable has a share of its own.
    fn hoist_changed(&mut self, operand: &mut Expr) {
        let ip = self.pass.ip;
        let container = self.ty(operand).filter(|ty| ip.counts_owners(ty));
        let kind = container.as_ref().and_then(|ty| ip.kind_from_type(ty));
        if let (Some(ty), Some(kind)) = (container, kind) {
            let made = self.provenance(operand);
            self.hoist_temp(operand, (ty, kind, made), true, false);
        } else if let Some(ctor) = self.ctor(operand, None) {
            self.hoist_temp(operand, ctor, false, false);
        } else {
            self.bind(operand, Use::Changes, &BTreeSet::new());
        }
    }

    /// Puts an owner that nobody keeps into a variable, which ends with the statement.
    pub(super) fn hoist_temp(
        &mut self,
        operand: &mut Expr,
        (ty, kind, prov): (TypeExpr, OwnedKind, Provenance),
        takes_share: bool,
        any_arm_moves: bool,
    ) {
        let span = operand.span();
        let name = self.new_name("__ax_tmp_");
        let mut value = std::mem::replace(operand, Expr::Var(name.clone(), span));
        if prov == Provenance::Mixed {
            self.flag_from_branches(&name, &mut value, span);
        } else if any_arm_moves {
            let flag = self.new_flag(&name);
            self.out.push(flag_stmt(flag, true, span));
        }
        self.eval(&mut value, true, span);
        self.define(&name, Some(ty), value, span);
        self.vars.kinds.insert(name.clone(), kind);
        if takes_share {
            let own = self.own_share(&name, prov, span);
            self.out.extend(own);
        }
        self.temps.push((name, span));
    }

    /// Gives an operand a variable, because a later operand moves out. `named_later` are the
    /// variables in the later operands.
    fn bind(&mut self, operand: &mut Expr, used: Use, named_later: &BTreeSet<String>) {
        let ty = self.ty(operand);
        if let Expr::Var(name, _) = operand {
            // A variable that is moved cannot change before the move. The value of a handle is in
            // the heap: only a new value for the variable itself makes a difference.
            let kind = ty.as_ref().and_then(|ty| self.pass.ip.kind_from_type(ty));
            if kind.is_some() && (used == Use::Keeps || !named_later.contains(name)) {
                return;
            }
            if name.starts_with("__ax_tmp_") || name.starts_with("__ax_ord_") {
                return;
            }
        }
        if is_constant(operand) {
            return;
        }
        let span = operand.span();
        let ctor = self.ctor(operand, ty.as_ref());
        let name = self.new_name("__ax_ord_");
        let mut value = std::mem::replace(operand, Expr::Var(name.clone(), span));
        if let Some((_, _, Provenance::Mixed)) = ctor {
            self.flag_from_branches(&name, &mut value, span);
        }
        self.eval(&mut value, true, span);
        self.define(&name, ty, value, span);
        if let Some((ty, kind, _)) = ctor {
            self.vars.types.entry(name.clone()).or_insert(ty);
            self.vars.kinds.insert(name.clone(), kind);
            self.owned.push((name.clone(), span));
            self.in_transit.insert(name);
        } else {
            self.vars.borrowed.insert(name);
        }
    }

    pub(super) fn define(&mut self, name: &str, ty: Option<TypeExpr>, value: Expr, span: Span) {
        if let Some(ty) = &ty {
            self.vars.types.insert(name.into(), ty.clone());
        }
        self.out.push(Stmt::Let {
            mutable: false,
            name: name.into(),
            ty,
            value,
            span,
        });
    }

    /// Clears the flag of a variable in the arms of a `match` that move a part out of it.
    pub(super) fn clear_flags_in_arms(&mut self, e: &mut Expr) {
        if let Expr::Match {
            scrutinee, arms, ..
        } = e
            && let Expr::Var(name, _) = peel_transparent(scrutinee)
            && let Some(flag) = self.vars.flags.get(name)
        {
            for arm in arms {
                if arm_extracts_owned_variant_field(arm, self.pass.ip) {
                    clear_flag_in_arm(arm, flag);
                    self.pass.counts.moves_tracked += 1;
                }
            }
        }
        for (operand, _) in operands(e) {
            self.clear_flags_in_arms(operand);
        }
    }
}

/// For each operand the variables in the operands after it, the last operand first.
fn names_after(e: &mut Expr) -> Vec<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    let mut after = Vec::new();
    for (operand, _) in operands(e).into_iter().rev() {
        after.push(names.clone());
        collect_all_vars_in_expr(operand, &mut names);
    }
    after
}

fn clear_flag_in_arm(arm: &mut MatchArm, flag: &str) {
    let clear = make_clear_flag_stmt(flag, arm.span);
    if let Expr::IfExpr {
        cond,
        then_blk,
        else_blk,
        ..
    } = &mut arm.body
        && matches!(cond.as_ref(), Expr::BoolLit(true, _))
    {
        then_blk.stmts.insert(0, clear.clone());
        if !else_blk.stmts.is_empty() || else_blk.tail.is_some() {
            else_blk.stmts.insert(0, clear);
        }
        return;
    }
    let span = arm.body.span();
    let body = std::mem::replace(&mut arm.body, Expr::UnitLit(span));
    arm.body = inline_block(Block {
        stmts: vec![clear],
        tail: Some(Box::new(body)),
        span,
    });
}
