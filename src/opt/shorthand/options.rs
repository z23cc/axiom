//! The methods of a list and a map that give an `Option`, see `OPTION_READS`.

use super::*;

/// The index or the key of a read. A program cannot write this name.
const AT: &str = "$at";

/// The list, the element and the result in the loop of a `find`. A program cannot write these names.
const LIST: &str = "$list";
const ITEM: &str = "$item";
const FOUND: &str = "$found";

/// Whether `e` is a range, a `map` or a `filter`.
fn is_stage(e: &Expr) -> bool {
    match e {
        Expr::MethodCall {
            receiver, method, ..
        } => matches!(
            (receiver.as_str(), method.as_str()),
            ("Range", "new") | (_, "map" | "filter")
        ),
        Expr::MethodCallExpr { method, .. } => matches!(method.as_str(), "map" | "filter"),
        _ => false,
    }
}

/// Whether `e` names something that is stored, and can run twice.
fn is_place(e: &Expr) -> bool {
    match e {
        Expr::Var(..) => true,
        Expr::FieldAccess { expr, .. } => is_place(expr),
        Expr::TableIndex { key, .. } => stable_operand(key),
        Expr::MethodCall { method, args, .. } if method == "get" => {
            args.iter().all(|arg| stable_operand(&arg.expr))
        }
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } if method == "get" => {
            is_place(receiver) && args.iter().all(|arg| stable_operand(&arg.expr))
        }
        _ => false,
    }
}

fn call_on(receiver: &Expr, method: &str, args: Vec<Expr>, span: Span) -> Expr {
    let (method, args) = (method.into(), args.into_iter().map(CallArg::read).collect());
    match receiver {
        Expr::Var(name, _) => Expr::MethodCall {
            receiver: name.clone(),
            method,
            args,
            span,
        },
        receiver => Expr::MethodCallExpr {
            receiver: Box::new(receiver.clone()),
            method,
            args,
            span,
        },
    }
}

/// Lets `get` and `pop` in `b`, which the compiler wrote as a source, be its own operations.
pub(crate) fn unmark_option_reads(b: &mut Block) {
    fn in_expr(e: &mut Expr) {
        if let Expr::MethodCall { method, .. } | Expr::MethodCallExpr { method, .. } = e
            && let Some(plain) = option_read(method)
        {
            *method = plain.into();
        }
        each_part(e, &mut in_part);
    }
    fn in_part(part: Part<'_>) {
        match part {
            Part::Expr(e) => in_expr(e),
            Part::Block(b) => unmark_option_reads(b),
        }
    }
    for stmt in &mut b.stmts {
        each_stmt_part(stmt, &mut in_part);
    }
    if let Some(tail) = &mut b.tail {
        in_expr(tail);
    }
}

impl Desugar<'_> {
    /// Takes the mark from `method`, a name of `OPTION_READS`, if its receiver is known to be no
    /// list and no map. The type of it is `owner`.
    pub(super) fn settle_option_read(&self, method: &mut String, owner: Option<&TypeExpr>) {
        let Some((plain, owner)) = option_read(method).zip(owner) else {
            return;
        };
        let owner = self.decls.types.resolve(&self.known(owner)).clone();
        if let TypeExpr::Named(name) = self.decls.place_ty(&owner)
            && self
                .decls
                .methods
                .contains_key(&(base_name(&name).into(), plain.into()))
        {
            *method = plain.into();
        }
    }

    /// Replaces `receiver.find(step)` by a loop if the receiver is a pipeline, which has no list with
    /// its elements, or if `generic_fns` cannot replace it, see `option_read_in_impl`.
    pub(super) fn find_in_pipeline(&mut self, e: &mut Expr) -> Option<TypeExpr> {
        let span = e.span();
        let (items, step) = match &*e {
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if method == "$find" => (Expr::Var(receiver.clone(), span), args),
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } if method == "$find" => ((**receiver).clone(), args),
            _ => return None,
        };
        if step.len() != 1 {
            return None;
        }
        // The loop has the receiver as the program wrote it.
        let reported = self.diagnostics.len();
        let owner = self.expr(&mut items.clone(), None);
        self.diagnostics.truncate(reported);
        let owner = self.known(&owner?);
        let owner = self.decls.types.resolve(&owner).clone();
        let in_impl = self.depends_on_impl(&owner) && self.decls.types.can_clone(&owner);
        // A program with an `Option` of its own does not have the function.
        let helper = self.decls.fns.contains_key("__axiom_vec_find");
        if !helper || !is_stage(&items) && !in_impl {
            return None;
        }
        let elem = self.elem_ty(&owner)?;
        let mut before = Vec::new();
        let (items, step, item) = if is_stage(&items) {
            (items, step.clone(), Expr::Var(ITEM.into(), span))
        } else {
            // A pipeline over the indices, because one over a list gives only words.
            let ([param], body) = step[0].expr.as_closure::<1>()?;
            let items = if is_place(&items) {
                items
            } else {
                before.push(let_stmt(LIST, None, items, span));
                Expr::Var(LIST.into(), span)
            };
            let read = |at: &str| call_on(&items, "get", vec![Expr::Var(at.into(), span)], span);
            let in_block = |stmts, tail| Block {
                stmts,
                tail: Some(Box::new(tail)),
                span,
            };
            let element = let_stmt(&param, Some(elem.clone()), read(AT), span);
            let test = Expr::IfExpr {
                cond: Box::new(Expr::BoolLit(true, span)),
                then_blk: in_block(vec![element], body),
                else_blk: in_block(Vec::new(), Expr::BoolLit(false, span)),
                span,
            };
            let step = Expr::Closure {
                params: vec![AT.into()],
                body: Box::new(test),
                span: step[0].expr.span(),
            };
            let len = call_on(&items, "len", Vec::new(), span);
            let bounds = vec![Expr::IntLit(0, span), len];
            let indices = call_on(&Expr::Var("Range".into(), span), "new", bounds, span);
            (indices, vec![CallArg::read(step)], read(ITEM))
        };
        let hits = Expr::MethodCallExpr {
            receiver: Box::new(items),
            method: "filter".into(),
            args: step,
            span,
        };
        let some = Expr::Call {
            callee: "Some".into(),
            args: vec![CallArg::read(item)],
            span,
        };
        let block = |stmts, tail: Option<Expr>| Block {
            stmts,
            tail: tail.map(Box::new),
            span,
        };
        let hit = vec![
            Stmt::Assign {
                target: LValue::Var(FOUND.into(), span),
                op: AssignOp::Assign,
                value: some,
                span,
            },
            Stmt::Break(span),
        ];
        let search = Stmt::ForIn {
            var: ITEM.into(),
            iter: hits,
            body: block(hit, None),
            span,
        };
        let option = TypeExpr::Named(format!("Option<{}>", elem.display()));
        let found = Stmt::Let {
            mutable: true,
            name: FOUND.into(),
            ty: Some(option.clone()),
            value: Expr::Var("None".into(), span),
            span,
        };
        before.extend([found, search]);
        let all = block(before, Some(Expr::Var(FOUND.into(), span)));
        *e = Expr::IfExpr {
            cond: Box::new(Expr::BoolLit(true, span)),
            then_blk: all,
            else_blk: block(Vec::new(), Some(Expr::Var("None".into(), span))),
            span,
        };
        self.expr(e, Some(&option));
        Some(option)
    }

    /// Whether a type parameter of the `impl` is in `ty`.
    fn depends_on_impl(&self, ty: &TypeExpr) -> bool {
        let params = self.impl_params.iter();
        let other = params
            .map(|param| (param.clone(), TypeExpr::Unit))
            .collect();
        subst_type_expr(ty, &other) != *ty
    }

    /// Replaces the call `e` of a method in `OPTION_READS` on a receiver of the type `owner`, if the
    /// type of the elements depends on a parameter of the `impl`. `generic_fns`, which replaces the
    /// other calls, runs before the copies of an `impl` exist.
    pub(super) fn option_read_in_impl(
        &mut self,
        e: &mut Expr,
        owner: &TypeExpr,
    ) -> Option<TypeExpr> {
        if self.impl_params.is_empty() {
            return None;
        }
        let (Expr::MethodCall { method, .. } | Expr::MethodCallExpr { method, .. }) = &*e else {
            return None;
        };
        let plain = option_read(method).filter(|plain| *plain != "find")?;
        let owner = self.decls.types.resolve(&self.known(owner)).clone();
        let TypeExpr::Named(name) = &owner else {
            return None;
        };
        let (is_map, held) = match parse_map_kv_tys(name) {
            Some((_, value)) => (true, value),
            None => (false, vec_elem_ty(name)?),
        };
        // A program with an `Option` of its own does not have the function.
        let helper = format!("__axiom_{}_{plain}", if is_map { "map" } else { "vec" });
        if !self.depends_on_impl(&owner) || !self.decls.fns.contains_key(&helper) {
            return None;
        }
        let span = e.span();
        if let Expr::MethodCallExpr { receiver, .. } = &*e
            && !is_place(receiver)
        {
            return None;
        }
        let (receiver, args) = match std::mem::replace(e, Expr::UnitLit(span)) {
            Expr::MethodCall { receiver, args, .. } => (Expr::Var(receiver, span), args),
            Expr::MethodCallExpr { receiver, args, .. } => (*receiver, args),
            _ => unreachable!(),
        };
        let call = |method: &str, args| call_on(&receiver, method, args, span);
        let compare = |op, lhs, rhs| Expr::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            span,
        };
        let block = |tail| Block {
            stmts: Vec::new(),
            tail: Some(Box::new(tail)),
            span,
        };
        let mut before = Vec::new();
        let (there, value) = match args.into_iter().next() {
            Some(arg) => {
                let mut at = arg.expr;
                if !stable_operand(&at) {
                    let at = std::mem::replace(&mut at, Expr::Var(AT.into(), span));
                    before.push(let_stmt(AT, None, at, span));
                }
                let there = if is_map {
                    call("has", vec![at.clone()])
                } else {
                    compare(BinOp::Lt, at.clone(), call("len", Vec::new()))
                };
                (there, call("get", vec![at]))
            }
            None => {
                let len = call("len", Vec::new());
                let there = compare(BinOp::Gt, len, Expr::IntLit(0, span));
                (there, call("pop", Vec::new()))
            }
        };
        let some = Expr::Call {
            callee: "Some".into(),
            args: vec![CallArg::read(value)],
            span,
        };
        let choose = |cond, then_blk| Expr::IfExpr {
            cond: Box::new(cond),
            then_blk,
            else_blk: block(Expr::Var("None".into(), span)),
            span,
        };
        *e = choose(there, block(some));
        if !before.is_empty() {
            let value = std::mem::replace(e, Expr::UnitLit(span));
            let mut with_index = block(value);
            with_index.stmts = before;
            *e = choose(Expr::BoolLit(true, span), with_index);
        }
        let option = TypeExpr::Named(format!("Option<{}>", held.display()));
        self.expr(e, Some(&option));
        Some(option)
    }
}
