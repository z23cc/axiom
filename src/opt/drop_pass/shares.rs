//! A container counts its owners: `__retain` adds one, and `__drop` ends one. So two variables can
//! have the same container, each with a share of its own, and an assignment to one of them ends only
//! the share of that one. A value of a type that the program declares has one owner.

use super::*;
use crate::opt::operands::{is_place, operands, Role};
use crate::opt::shorthand::{each_part, each_stmt_part, Part};

/// The variables of a function whose value does not stay with one name.
#[derive(Default)]
pub(in crate::opt) struct Handles {
    /// They can get another value: from an assignment, or from a function that has them as `mut`.
    pub(super) replaced: BTreeSet<String>,
    /// The same, or a field or an element of them can.
    pub(super) changed: BTreeSet<String>,
    /// The types of all variables that can own something. No two of them have the same name.
    pub(super) types: BTreeMap<String, TypeExpr>,
}

impl Handles {
    pub(super) fn of(body: &mut Block) -> Self {
        let mut handles = Handles::default();
        handles.block(body);
        handles
    }

    fn block(&mut self, blk: &mut Block) {
        for stmt in &mut blk.stmts {
            match stmt {
                Stmt::Assign {
                    target: LValue::Var(name, _),
                    ..
                } => {
                    self.replaced.insert(name.clone());
                    self.changed.insert(name.clone());
                }
                Stmt::Assign {
                    target: LValue::Index { base, .. },
                    ..
                } => {
                    self.changed.insert(base.clone());
                }
                _ => {}
            }
            each_stmt_part(stmt, &mut |mut part| {
                // A statement has no reader for its block's result. Give it ordinary
                // expression-statement cleanup before collecting moves and escapes.
                if let Part::Block(block) = &mut part {
                    if let Some(tail) = block.tail.take() {
                        let span = tail.span();
                        block.stmts.push(Stmt::ExprStmt { expr: *tail, span });
                    }
                }
                self.part(part);
            });
        }
        if let Some(tail) = &mut blk.tail {
            self.part(Part::Expr(tail));
        }
    }

    fn part(&mut self, part: Part) {
        let e = match part {
            Part::Expr(e) => e,
            Part::Block(blk) => return self.block(blk),
        };
        // These drop a value of a map.
        let drops = |method: &str| matches!(method, "set" | "remove" | "clear");
        match e {
            Expr::MethodCall {
                receiver, method, ..
            } if drops(method) => {
                self.changed.insert(receiver.clone());
            }
            Expr::MethodCallExpr {
                receiver, method, ..
            } if drops(method) => self.changed.extend(projection_root(receiver).cloned()),
            _ => {}
        }
        match e {
            Expr::Call { args, .. }
            | Expr::MethodCall { args, .. }
            | Expr::MethodCallExpr { args, .. } => {
                for arg in args.iter().filter(|arg| arg.mode == ParamMode::Mut) {
                    if let Expr::Var(name, _) = peel_transparent(&arg.expr) {
                        self.replaced.insert(name.clone());
                    }
                    self.changed.extend(projection_root(&arg.expr).cloned());
                }
            }
            _ => {}
        }
        each_part(e, &mut |part| self.part(part));
    }
}

impl InterprocInfo {
    pub(super) fn counts_owners(&self, ty: &TypeExpr) -> bool {
        (self.kind_from_type(ty)).is_some_and(|kind| !matches!(kind, OwnedKind::Custom(_)))
    }

    /// Whether the variable of `let name: ty = value` has a share of its own in a container that
    /// somebody else has, too.
    pub(super) fn takes_share(
        &self,
        name: &str,
        ty: Option<&TypeExpr>,
        value: &Expr,
        types: &BTreeMap<String, TypeExpr>,
    ) -> bool {
        let is_shared = || {
            is_place(peel_transparent(value))
                || self.handles.replaced.contains(name)
                || self.reads_owned_element(value, types)
        };
        !is_soa_read_binding(name) && ty.is_some_and(|ty| self.counts_owners(ty)) && is_shared()
    }

    /// Whether a map or row vector can drop the value of `e` while
    /// somebody still uses `e`.
    pub(super) fn reads_owned_element(&self, e: &Expr, types: &BTreeMap<String, TypeExpr>) -> bool {
        let owns_rows = |ty: &TypeExpr| {
            crate::verify::expr_ty::owns_vector_rows(ty)
                || self.resource_element(ty).is_some_and(|elem| {
                    matches!(self.resolve_ty(&elem), TypeExpr::Named(n) if self.row_holders.contains(n))
                })
        };
        let drops_elements = |ty: Option<&TypeExpr>| {
            let kind = ty.and_then(|ty| self.kind_from_type(ty));
            matches!(kind, Some(OwnedKind::Map | OwnedKind::StrMap)) || ty.is_some_and(owns_rows)
        };
        let tail =
            |blk: &Block| (blk.tail.as_deref()).is_some_and(|e| self.reads_owned_element(e, types));
        match peel_transparent(e) {
            Expr::TableIndex { table, .. } => types.get(table).is_some_and(owns_rows),
            Expr::MethodCall {
                receiver, method, ..
            } => reads_element(method) && drops_elements(types.get(receiver)),
            Expr::MethodCallExpr {
                receiver, method, ..
            } => {
                let ty = || infer_expr_type(receiver, None, types, &BTreeSet::new(), self);
                reads_element(method) && drops_elements(ty().as_ref())
            }
            Expr::FieldAccess { expr, .. } => self.reads_owned_element(expr, types),
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => tail(then_blk) || tail(else_blk),
            Expr::Match { arms, .. } => arms
                .iter()
                .any(|arm| self.reads_owned_element(&arm.body, types)),
            _ => false,
        }
    }
}

impl Scope<'_, '_> {
    /// The statement that gives the variable `name` a share of its value, if `made` says that it has
    /// none. The owner of a `Mixed` value has a flag up to here.
    pub(super) fn own_share(&mut self, name: &str, made: Provenance, span: Span) -> Option<Stmt> {
        let retain = make_retain_stmt(name, span);
        match made {
            Provenance::Owned => None,
            Provenance::Borrowed => Some(retain),
            Provenance::Mixed => {
                let is_new = Expr::Var(self.vars.flags.remove(name)?, span);
                Some(Stmt::If {
                    cond: Expr::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(is_new),
                        span,
                    },
                    then_blk: Block {
                        stmts: vec![retain],
                        tail: None,
                        span,
                    },
                    else_blk: None,
                    span,
                })
            }
        }
    }

    /// Gives each container in `of` one more owner, because a call that gets the variable of `of` as
    /// `mut` can replace it there. Returns these owners.
    pub(super) fn own_parts(
        &mut self,
        of: Expr,
        ty: &TypeExpr,
        then: &mut Vec<Stmt>,
    ) -> Vec<Owner> {
        let ip = self.pass.ip;
        let span = of.span();
        if let Some(kind) = ip.kind_from_type(ty).filter(|_| ip.counts_owners(ty)) {
            let name = self.new_name("__ax_part_");
            self.vars.kinds.insert(name.clone(), kind);
            then.push(Stmt::Let {
                mutable: false,
                name: name.clone(),
                ty: Some(ty.clone()),
                value: of,
                span,
            });
            then.push(make_retain_stmt(&name, span));
            return vec![(name, span)];
        }
        let (TypeExpr::Named(owner) | TypeExpr::Typestate(owner, _)) = ip.resolve_ty(ty) else {
            return Vec::new();
        };
        if let Some(kind) = ip.parts_kind(owner) {
            let name = self.new_name("__ax_part_");
            self.vars.kinds.insert(name.clone(), kind);
            then.push(Stmt::Let {
                mutable: false,
                name: name.clone(),
                ty: Some(ty.clone()),
                value: of,
                span,
            });
            let expr = Expr::Call {
                callee: elements::parts_fn("keep", owner),
                args: vec![CallArg::read(Expr::Var(name.clone(), span))],
                span,
            };
            then.push(Stmt::ExprStmt { expr, span });
            return vec![(name, span)];
        }
        let mut owners = Vec::new();
        for field in ip.struct_owned_fields.get(owner).into_iter().flatten() {
            if let Some(ty) = ip.declared_types.field(owner, field) {
                let part = Expr::FieldAccess {
                    expr: Box::new(of.clone()),
                    field: field.clone(),
                    span,
                };
                owners.extend(self.own_parts(part, ty, then));
            }
        }
        owners
    }

    fn has_container(&self, ty: &TypeExpr) -> bool {
        let ip = self.pass.ip;
        (ip.declared_types).has_part(ty, &|ty| ip.counts_owners(ty))
    }

    /// Whether changing one of `names` could invalidate a container read by `e`.
    fn reads_any(&self, e: &Expr, names: &BTreeSet<String>) -> bool {
        if names.is_empty() {
            return false;
        }
        let reads_owner =
            || is_place(peel_transparent(e)) || self.provenance(e) == Provenance::Borrowed;
        let mut used = BTreeSet::new();
        collect_all_vars_in_expr(e, &mut used);
        // A later argument can replace the slot through another name for
        // the same container. The element needs its own share across the call.
        (!used.is_disjoint(names) || self.pass.ip.reads_owned_element(e, &self.vars.types))
            && reads_owner()
            && self.ty(e).is_some_and(|ty| self.has_container(&ty))
    }

    /// For each operand of `e` the variables that a later one, or an arm, gives another container.
    /// The last operand comes first.
    fn changed_after(&self, e: &mut Expr) -> Vec<BTreeSet<String>> {
        if self.pass.ip.handles.changed.is_empty() {
            return Vec::new();
        }
        let mut later = Handles::default();
        if let Expr::Match { arms, .. } = e {
            (arms.iter_mut()).for_each(|arm| later.part(Part::Expr(&mut arm.body)));
        }
        let mut after = Vec::new();
        for (operand, _) in operands(e).into_iter().rev() {
            after.push(later.changed.clone());
            later.part(Part::Expr(operand));
        }
        after
    }

    /// Which operands of `e` read a container that a later one, or the function that `e` calls,
    /// replaces.
    pub(super) fn replaced_operands(&self, e: &mut Expr) -> Vec<bool> {
        let mut after = self.changed_after(e);
        let mut called = BTreeSet::new();
        if let Expr::Call { args, .. }
        | Expr::MethodCall { args, .. }
        | Expr::MethodCallExpr { args, .. } = e
        {
            let changed = args.iter().filter(|arg| arg.mode == ParamMode::Mut);
            called.extend(changed.filter_map(|arg| projection_root(&arg.expr).cloned()));
        }
        if called.is_empty() && after.iter().all(BTreeSet::is_empty) {
            return Vec::new();
        }
        let operands = operands(e).into_iter();
        operands
            .map(|(operand, role)| {
                let mut names = after.pop().unwrap_or_default();
                if role == Role::Value {
                    names.extend(called.iter().cloned());
                }
                self.reads_any(operand, &names)
            })
            .collect()
    }

    /// Puts the container that `operand` reads into a variable, with an owner for the statement.
    pub(super) fn keep(&mut self, operand: &mut Expr) {
        let Some(ty) = self.ty(operand) else { return };
        let span = operand.span();
        let name = self.new_name("__ax_ord_");
        let mut value = std::mem::replace(operand, Expr::Var(name.clone(), span));
        self.eval(&mut value, true, span);
        self.define(&name, Some(ty.clone()), value, span);
        self.vars.borrowed.insert(name.clone());
        let mut then = Vec::new();
        let owners = self.own_parts(Expr::Var(name, span), &ty, &mut then);
        self.out.extend(then);
        self.temps.extend(owners);
    }

    /// Whether `e` is a container that can have another owner.
    pub(super) fn is_shared(&self, e: &Expr) -> bool {
        self.ty(e).is_some_and(|ty| self.pass.ip.counts_owners(&ty))
            && (is_place(peel_transparent(e)) || self.provenance(e) != Provenance::Owned)
    }

    /// Puts the container `value` into a variable, with a share for the one that stores it.
    pub(super) fn share(&mut self, value: &mut Expr) {
        let made = if is_place(peel_transparent(value)) {
            Provenance::Borrowed
        } else {
            self.provenance(value)
        };
        let ty = self.ty(value);
        self.with_share(value, ty, made);
    }

    fn with_share(&mut self, value: &mut Expr, ty: Option<TypeExpr>, made: Provenance) {
        let span = value.span();
        let new = self.new_name("__ax_new_");
        if made == Provenance::Mixed {
            self.flag_from_branches(&new, value, span);
        }
        self.eval(value, true, span);
        let value = std::mem::replace(value, Expr::Var(new.clone(), span));
        self.define(&new, ty, value, span);
        let own = self.own_share(&new, made, span);
        self.out.extend(own);
    }

    /// Rewrites `name = value`, where `name` has a container: the new container gets its owner, the
    /// old one loses it, and then the variable changes.
    pub(super) fn replace(&mut self, name: &str, value: &mut Expr, span: Span) {
        self.hoist(value);
        let new = if let Expr::Var(from, _) = peel_transparent(value) {
            self.out.push(make_retain_stmt(from, span));
            value.clone()
        } else {
            let made = self.provenance(value);
            let ty = self.vars.types.get(name).cloned();
            self.with_share(value, ty, made);
            value.clone()
        };
        self.drop_owner(&(name.into(), span));
        self.out.push(Stmt::Assign {
            target: LValue::Var(name.into(), span),
            op: AssignOp::Assign,
            value: new,
            span,
        });
        if let Some(flag) = self.vars.flags.get(name) {
            self.out.push(make_set_flag_stmt(flag, span));
        }
    }
}
