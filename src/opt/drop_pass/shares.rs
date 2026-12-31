//! A container counts its owners: `__retain` adds one, and `__drop` ends one. So two variables can
//! have the same container, each with a share of its own, and an assignment to one of them ends only
//! the share of that one. A value of a type that the program declares has one owner.

use super::*;
use crate::opt::mono::loop_vectors::Names;
use crate::opt::operands::{is_place, operands, Role};
use crate::opt::walk::{expr_parts, stmt_parts, Part};

/// The variables of a function whose value does not stay with one name.
#[derive(Default)]
pub(in crate::opt) struct Handles {
    /// They can get another value: from an assignment, or from a function that has them as `mut`.
    pub(super) replaced: BTreeSet<String>,
    /// Referenced as a value or captured by code that can run later.
    pub(super) passed: BTreeSet<String>,
    /// The types of all variables that can own something. No two of them have the same name.
    pub(super) types: BTreeMap<String, TypeExpr>,
    /// All variables, with their types as far as they are known.
    pub(super) variables: Env,
    /// The variables that can stand for the vector of another one.
    pub(super) names: Names,
    /// Whether something in the function can end a container that somebody reads.
    pub(super) can_end: bool,
}

impl Handles {
    pub(super) fn of(body: &mut Block) -> Self {
        let mut handles = Handles {
            names: Names::of(body),
            ..Handles::default()
        };
        handles.block(body);
        handles
    }

    fn block(&mut self, blk: &mut Block) {
        for stmt in &mut blk.stmts {
            end_unused(stmt);
            if let Stmt::Assign {
                target: LValue::Var(name, _),
                ..
            } = stmt
            {
                self.replaced.insert(name.clone());
            }
            if let Stmt::Spawn { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::ParFor { body, .. } = stmt
            {
                crate::opt::concurrent::collect_free_vars_block(
                    body,
                    &BTreeSet::new(),
                    &mut self.passed,
                );
            }
            stmt_parts(stmt, &mut |mut part| {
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
        match e {
            Expr::Var(name, _) => {
                self.passed.insert(name.clone());
            }
            Expr::Closure { body, .. } => collect_all_vars_in_expr(body, &mut self.passed),
            Expr::Call { args, .. }
            | Expr::MethodCall { args, .. }
            | Expr::MethodCallExpr { args, .. } => {
                for arg in args.iter().filter(|arg| arg.mode == ParamMode::Mut) {
                    if let Expr::Var(name, _) = peel_transparent(&arg.expr) {
                        self.replaced.insert(name.clone());
                    }
                }
            }
            _ => {}
        }
        // A field path used as a receiver is a place, just like a named receiver.
        if let Expr::MethodCallExpr { receiver, args, .. } = e {
            if projection_root(receiver).is_some() {
                for arg in args {
                    self.part(Part::Expr(&mut arg.expr));
                }
                return;
            }
        }
        expr_parts(e, &mut |part| self.part(part));
    }
}

pub(super) struct ElementRead<'e> {
    // A temporary receiver or a fallback argument need not live past the statement.
    pub(super) owner: Option<&'e String>,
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

    pub(super) fn element_read<'e>(
        &self,
        e: &'e Expr,
        types: &BTreeMap<String, TypeExpr>,
    ) -> Option<ElementRead<'e>> {
        let drops_elements =
            |ty: Option<&TypeExpr>| ty.is_some_and(|ty| self.owned_element(ty).is_some());
        let of_method = |owner: Option<&'e String>, method: &str| ElementRead {
            owner: owner.filter(|_| method != "get_or"),
        };
        match peel_transparent(e) {
            Expr::TableIndex { table, .. } => {
                drops_elements(types.get(table)).then_some(ElementRead { owner: Some(table) })
            }
            Expr::MethodCall {
                receiver, method, ..
            } if reads_element(method) => {
                drops_elements(types.get(receiver)).then(|| of_method(Some(receiver), method))
            }
            Expr::MethodCallExpr {
                receiver, method, ..
            } if reads_element(method) => {
                let ty = infer_expr_type(receiver, None, types, &BTreeSet::new(), self);
                drops_elements(ty.as_ref()).then(|| of_method(projection_root(receiver), method))
            }
            _ => None,
        }
    }

    /// Whether a map or row vector can drop the value of `e` while
    /// somebody still uses `e`.
    pub(super) fn reads_owned_element(&self, e: &Expr, types: &BTreeMap<String, TypeExpr>) -> bool {
        let tail =
            |blk: &Block| (blk.tail.as_deref()).is_some_and(|e| self.reads_owned_element(e, types));
        match peel_transparent(e) {
            Expr::FieldAccess { expr, .. } => self.reads_owned_element(expr, types),
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => tail(then_blk) || tail(else_blk),
            Expr::Match { arms, .. } => arms
                .iter()
                .any(|arm| self.reads_owned_element(&arm.body, types)),
            _ => self.element_read(e, types).is_some(),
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

    /// Whether `e` gives a container that somebody else owns.
    fn reads_container(&self, e: &Expr) -> bool {
        (projection_root(e).is_some() || self.provenance(e) != Provenance::Owned)
            && self.ty(e).is_some_and(|ty| self.has_container(&ty))
    }

    /// Which operands of `e` read a container that can end before `e` is done: through a later
    /// operand, in the guards and the arms of a `match`, or in the function that `e` calls.
    pub(super) fn replaced_operands(&self, e: &mut Expr) -> Vec<bool> {
        if !self.pass.ip.handles.can_end {
            return Vec::new();
        }
        let reads = operands(e).into_iter();
        let reads: Vec<_> = reads
            .map(|(operand, role)| role != Role::InPlace && self.reads_container(operand))
            .collect();
        if !reads.contains(&true) {
            return Vec::new();
        }
        let finder = || Finder {
            ip: self.pass.ip,
            types: &self.vars.types,
            found: Endings::default(),
        };
        let mut inside = finder();
        inside.expr(e);
        if let Expr::Match { arms, .. } = e {
            for arm in arms {
                (arm.guard.iter_mut()).for_each(|guard| inside.part(Part::Expr(guard)));
                inside.part(Part::Expr(&mut arm.body));
            }
        }
        let mut later = finder();
        let mut ending = Vec::new();
        for ((operand, role), reads) in operands(e).into_iter().zip(reads).rev() {
            // `e` itself needs a place as it is, to change it.
            let in_e = role == Role::Value && inside.found.can_end(operand);
            ending.push(reads && (in_e || later.found.can_end(operand)));
            later.part(Part::Expr(operand));
        }
        ending.reverse();
        ending
    }

    /// Puts the container that `operand` reads into a variable, with an owner for the statement.
    pub(super) fn keep(&mut self, operand: &mut Expr) {
        let Some(ty) = self.ty(operand) else { return };
        let span = operand.span();
        if let Some(ctor) = self.ctor(operand, None) {
            // Only some branches give a new value. The others read one that needs a share.
            let is_container = self.pass.ip.counts_owners(&ty);
            self.hoist_temp(operand, ctor, is_container, false);
            if !is_container {
                self.keep_parts(operand.clone(), &ty);
            }
            return;
        }
        let name = self.new_name("__ax_ord_");
        let mut value = std::mem::replace(operand, Expr::Var(name.clone(), span));
        self.eval(&mut value, true, span);
        self.define(&name, Some(ty.clone()), value, span);
        self.vars.borrowed.insert(name.clone());
        self.keep_parts(Expr::Var(name, span), &ty);
    }

    fn keep_parts(&mut self, of: Expr, ty: &TypeExpr) {
        let mut then = Vec::new();
        let owners = self.own_parts(of, ty, &mut then);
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
