//! Which functions of a module have something to prove.

use super::*;

pub(super) enum Node<'a> {
    Stmt(&'a Stmt),
    Expr(&'a Expr),
}

/// Calls `visit` with every statement and expression in `block`.
pub(super) fn walk_block<'a>(block: &'a Block, visit: &mut dyn FnMut(Node<'a>)) {
    for stmt in &block.stmts {
        visit(Node::Stmt(stmt));
        match stmt {
            Stmt::Let { value, .. } | Stmt::ExprStmt { expr: value, .. } => walk(value, visit),
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                    walk(key, visit);
                }
                walk(value, visit);
            }
            Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                value.iter().for_each(|e| walk(e, visit));
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                walk(cond, visit);
                walk_block(then_blk, visit);
                else_blk.iter().for_each(|b| walk_block(b, visit));
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                walk(cond, visit);
                invariants.iter().for_each(|e| walk(e, visit));
                decreases.iter().for_each(|e| walk(e, visit));
                walk_block(body, visit);
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                walk(start, visit);
                walk(end, visit);
                walk_block(body, visit);
            }
            Stmt::ForIn { iter, body, .. } => {
                walk(iter, visit);
                walk_block(body, visit);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                walk_block(body, visit);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
    block.tail.iter().for_each(|e| walk(e, visit));
}

fn walk<'a>(expr: &'a Expr, visit: &mut dyn FnMut(Node<'a>)) {
    visit(Node::Expr(expr));
    match expr {
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..)
        | Expr::Hole { .. } => {}
        Expr::Old(e, _)
        | Expr::Unary { expr: e, .. }
        | Expr::FieldAccess { expr: e, .. }
        | Expr::TableIndex { key: e, .. }
        | Expr::Declassify { expr: e, .. }
        | Expr::Sanitize { expr: e, .. }
        | Expr::Closure { body: e, .. }
        | Expr::Comptime { expr: e, .. }
        | Expr::Try { expr: e, .. } => walk(e, visit),
        Expr::Binary { lhs, rhs, .. } => {
            walk(lhs, visit);
            walk(rhs, visit);
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            fields.iter().for_each(|(_, e)| walk(e, visit));
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            args.iter().for_each(|a| walk(&a.expr, visit));
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            walk(receiver, visit);
            args.iter().for_each(|a| walk(&a.expr, visit));
        }
        Expr::TierRpc { body, .. } => walk_block(body, visit),
        Expr::Match {
            scrutinee, arms, ..
        } => {
            walk(scrutinee, visit);
            for arm in arms {
                arm.guard.iter().for_each(|e| walk(e, visit));
                walk(&arm.body, visit);
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            walk(cond, visit);
            walk_block(then_blk, visit);
            walk_block(else_blk, visit);
        }
        Expr::Handle { body, arms, .. } => {
            walk(body, visit);
            arms.iter().for_each(|arm| walk(&arm.body, visit));
        }
        Expr::FormatStr { parts, .. } => {
            for part in parts {
                if let FormatPart::Expr(e) = part {
                    walk(e, visit);
                }
            }
        }
        Expr::VecLit { elems, .. } => elems.iter().for_each(|e| walk(e, visit)),
    }
}

/// The places whose type has a predicate.
#[derive(Default)]
pub(super) struct ObligationIndex<'a> {
    refinements: BTreeSet<&'a str>,
    /// The structs, enums and tables with such a field.
    owners: BTreeSet<&'a str>,
    fields: BTreeSet<&'a str>,
    /// The functions, methods and operations with such a parameter.
    callees: BTreeSet<&'a str>,
}

impl<'a> ObligationIndex<'a> {
    pub(super) fn new(m: &'a Module) -> Self {
        let mut index = Self::default();
        loop {
            let known = index.refinements.len();
            for item in &m.items {
                if let Item::TypeAlias(alias) = item {
                    let is_plain = matches!(alias.predicate, Expr::BoolLit(true, _));
                    if !is_plain || index.is_refined(&alias.base_ty) {
                        index.refinements.insert(&alias.name);
                    }
                }
            }
            if index.refinements.len() == known {
                break;
            }
        }
        if index.refinements.is_empty() {
            return index;
        }
        for item in &m.items {
            match item {
                Item::Struct(s) => index.add_fields(&s.name, &s.fields),
                Item::Table(t) => index.add_fields(&t.name, &t.fields),
                Item::Typestate(t) => {
                    let variants = t.variants.iter();
                    variants.for_each(|v| index.add_fields(&t.name, &v.fields));
                }
                Item::Fn(f) => index.add_callee(&f.name, &f.params),
                Item::ExternFn(f) => index.add_callee(&f.name, &f.params),
                Item::Effect(e) => {
                    let ops = e.ops.iter();
                    ops.for_each(|op| index.add_callee(&op.name, &op.params));
                }
                Item::Impl(i) => {
                    let methods = i.methods.iter();
                    methods.for_each(|f| index.add_callee(&f.name, &f.params));
                }
                Item::TypeAlias(_) | Item::Test(_) | Item::Trait(_) => {}
            }
        }
        index
    }

    fn add_fields(&mut self, owner: &'a str, fields: &'a [FieldDef]) {
        for field in fields {
            if self.is_refined(&field.ty) {
                self.owners.insert(base_name(owner));
                self.fields.insert(&field.name);
            }
        }
    }

    fn add_callee(&mut self, name: &'a str, params: &[Param]) {
        if params.iter().any(|p| self.is_refined(&p.ty)) {
            self.callees.insert(name);
        }
    }

    /// Whether `ty` itself has a predicate. One inside of `Vec<T>` is not checked.
    fn is_refined(&self, ty: &TypeExpr) -> bool {
        let mut found = false;
        visit_strings(ty, |name| found |= self.refinements.contains(name));
        found
    }

    pub(super) fn needs_prover(&self, f: &FnDef) -> bool {
        if !f.requires.is_empty() || !f.ensures.is_empty() || f.decreases.is_some() {
            return true;
        }
        let mut found =
            self.is_refined(&f.ret_ty) || f.params.iter().any(|p| self.is_refined(&p.ty));
        walk_block(&f.body, &mut |node| {
            found |= match node {
                Node::Stmt(stmt) => self.is_stmt_with_obligation(stmt),
                Node::Expr(expr) => self.fills_refined_place(expr),
            };
        });
        found
    }

    fn is_stmt_with_obligation(&self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::While {
                invariants,
                decreases,
                ..
            } => !invariants.is_empty() || decreases.is_some(),
            Stmt::Let { ty: Some(ty), .. } => self.is_refined(ty),
            Stmt::Assign {
                target: LValue::Field { field, .. } | LValue::TableField { field, .. },
                ..
            } => self.fields.contains(field.as_str()),
            _ => false,
        }
    }

    fn fills_refined_place(&self, expr: &Expr) -> bool {
        if let Expr::Call { args, .. }
        | Expr::MethodCall { args, .. }
        | Expr::MethodCallExpr { args, .. } = expr
        {
            let mut lent = args.iter().filter(|a| a.mode == ParamMode::Mut);
            if lent.any(|a| self.is_in_refined_field(&a.expr)) {
                return true;
            }
        }
        match expr {
            Expr::StructLit { name, .. } => self.owners.contains(base_name(name)),
            Expr::VariantLit { typestate, .. } => self.owners.contains(base_name(typestate)),
            // As a value it can be called from anywhere.
            Expr::Call { callee: name, .. } | Expr::Var(name, _) => {
                self.callees.contains(name.as_str())
            }
            Expr::MethodCall {
                receiver, method, ..
            } => {
                let only_reads = matches!(method.as_str(), "len" | "sum");
                self.callees.contains(method.as_str())
                    || (!only_reads && self.owners.contains(receiver.as_str()))
            }
            Expr::MethodCallExpr {
                receiver, method, ..
            } => self.callees.contains(method.as_str()) || self.is_in_refined_field(receiver),
            _ => false,
        }
    }

    fn is_in_refined_field(&self, mut place: &Expr) -> bool {
        while let Expr::FieldAccess { expr, field, .. } = place {
            if self.fields.contains(field.as_str()) {
                return true;
            }
            place = expr;
        }
        false
    }
}
