//! Owners that something outside of their block still reads when the block ends.

use super::*;
use crate::verify::builtins::is_text_module;

/// The owners in `blk` that a value outside of it can point into: the text of a `StrBuf`
/// (`o = b.as_str()`), or a container in a struct (`k = p.v`). They cannot be dropped with the
/// block. `owned` are the parameters that belong to `blk`.
pub(super) fn collect_viewed_outside(
    blk: &Block,
    ip: &InterprocInfo,
    var_types: &BTreeMap<String, TypeExpr>,
    owned: &[(String, Span)],
) -> BTreeSet<String> {
    let mut views = Views {
        ip,
        types: var_types.clone(),
        inside: owned.iter().map(|(name, _)| name.clone()).collect(),
        owners: BTreeMap::new(),
        outside: BTreeSet::new(),
    };
    // A loop can use a variable before the statement that puts a view into it.
    loop {
        let known = views.known();
        views.block(blk);
        if views.known() == known {
            break;
        }
    }
    &views.outside & &views.inside
}

struct Views<'a> {
    ip: &'a InterprocInfo,
    types: BTreeMap<String, TypeExpr>,
    /// The variables that the block declares.
    inside: BTreeSet<String>,
    /// The owners that a variable can point into.
    owners: BTreeMap<String, BTreeSet<String>>,
    outside: BTreeSet<String>,
}

impl Views<'_> {
    fn known(&self) -> usize {
        self.outside.len() + self.owners.values().map(BTreeSet::len).sum::<usize>()
    }

    fn ty(&self, e: &Expr) -> Option<TypeExpr> {
        let ty = infer_expr_type(e, None, &self.types, &BTreeSet::new(), self.ip)?;
        Some(self.ip.resolve_ty(&ty).clone())
    }

    /// Whether a function can return text that a value of this type owns.
    fn has_text(&self, ty: &TypeExpr) -> bool {
        let is_text = |ty: &TypeExpr| matches!(ty, TypeExpr::Named(name) if name == "StrBuf");
        self.ip.declared_types.has_part(ty, &is_text)
    }

    /// Adds the owners that the value of `e` can point into.
    fn of(&self, e: &Expr, out: &mut BTreeSet<String>) {
        use TypeExpr::{Bool, F64, I64, U64, Unit};
        let ty = self.ty(e);
        if matches!(ty, Some(U64 | I64 | F64 | Bool | Unit)) {
            return;
        }
        match peel_transparent(e) {
            Expr::Var(name, _) => out.extend(self.owners.get(name).into_iter().flatten().cloned()),
            Expr::FieldAccess { expr, .. } => {
                self.of(expr, out);
                if ty.is_some_and(|ty| self.ip.kind_from_type(&ty).is_some()) {
                    out.extend(projection_root(expr).cloned());
                }
            }
            // The other functions of `Str` make new text.
            Expr::MethodCall {
                receiver, method, ..
            } if is_text_module(receiver) && method != "replace" => {}
            Expr::MethodCall {
                receiver,
                args,
                span,
                ..
            } => {
                self.of_operand(&Expr::Var(receiver.clone(), *span), out);
                args.iter().for_each(|a| self.of_operand(&a.expr, out));
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.of_operand(receiver, out);
                args.iter().for_each(|a| self.of_operand(&a.expr, out));
            }
            Expr::Call { args, .. } => args.iter().for_each(|a| self.of_operand(&a.expr, out)),
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                fields.iter().for_each(|(_, v)| self.of(v, out));
            }
            Expr::VecLit { elems, .. } => elems.iter().for_each(|v| self.of(v, out)),
            // With one part it is the text of that part. With more it is new text.
            Expr::FormatStr { parts, .. } => {
                if let [FormatPart::Expr(part)] = parts.as_slice() {
                    self.of(part, out);
                }
            }
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => {
                let tails = [&then_blk.tail, &else_blk.tail].into_iter().flatten();
                tails.for_each(|tail| self.of(tail, out));
            }
            Expr::Match { arms, .. } => arms.iter().for_each(|arm| self.of(&arm.body, out)),
            Expr::Try { expr, .. } => self.of(expr, out),
            _ => {}
        }
    }

    /// The same for what a function returns that has `e` as an argument.
    fn of_operand(&self, e: &Expr, out: &mut BTreeSet<String>) {
        self.of(e, out);
        if self.ty(e).is_some_and(|ty| self.has_text(&ty)) {
            out.extend(projection_root(e).cloned());
        }
    }

    /// `name` gets a value that points into the `owners`.
    fn store(&mut self, name: &str, owners: BTreeSet<String>) {
        if self.inside.contains(name) {
            self.owners.entry(name.into()).or_default().extend(owners);
        } else {
            self.outside.extend(owners);
        }
    }

    fn block(&mut self, blk: &Block) {
        for stmt in &blk.stmts {
            match stmt {
                Stmt::Let {
                    name, ty, value, ..
                } => {
                    self.expr(value);
                    if let Some(ty) = ty.clone().or_else(|| self.ty(value)) {
                        self.types.insert(name.clone(), ty);
                    }
                    self.inside.insert(name.clone());
                    let mut owners = BTreeSet::new();
                    self.of(value, &mut owners);
                    self.store(name, owners);
                }
                Stmt::Assign { target, value, .. } => {
                    self.expr(value);
                    let mut owners = BTreeSet::new();
                    self.of(value, &mut owners);
                    if let LValue::Var(name, _) = target {
                        // The variable has a share of the container. Only text is left to point to.
                        let ty = self.types.get(name);
                        if ty.is_some_and(|ty| self.ip.counts_owners(ty)) {
                            let types = &self.types;
                            let has_text = |ty: &TypeExpr| self.has_text(ty);
                            owners.retain(|owner| types.get(owner).is_none_or(has_text));
                        }
                    }
                    let (LValue::Var(name, _)
                    | LValue::Field { base: name, .. }
                    | LValue::Index { base: name, .. }
                    | LValue::TableField { table: name, .. }) = target;
                    self.store(name, owners);
                }
                Stmt::ExprStmt { expr, .. } => self.expr(expr),
                Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
                    value.iter().for_each(|v| self.expr(v));
                }
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                } => {
                    self.expr(cond);
                    self.block(then_blk);
                    else_blk.iter().for_each(|blk| self.block(blk));
                }
                Stmt::While { cond, body, .. } => {
                    self.expr(cond);
                    self.block(body);
                }
                Stmt::ForIn {
                    var, iter, body, ..
                } => {
                    self.inside.insert(var.clone());
                    let mut owners = BTreeSet::new();
                    self.of(iter, &mut owners);
                    self.store(var, owners);
                    self.block(body);
                }
                Stmt::ForRange { body, .. }
                | Stmt::ParFor { body, .. }
                | Stmt::Parallel { body, .. }
                | Stmt::Spawn { body, .. }
                | Stmt::Arena { body, .. } => self.block(body),
                Stmt::Break(_) | Stmt::Continue(_) => {}
            }
        }
        if let Some(tail) = &blk.tail {
            self.expr(tail);
        }
    }

    /// Finds the views that a call in `e` puts into a variable.
    fn expr(&mut self, e: &Expr) {
        match peel_transparent(e) {
            Expr::MethodCall { receiver, args, .. } => {
                args.iter().for_each(|a| self.expr(&a.expr));
                // `StrBuf` and `Map` copy text.
                let keeps = match self.types.get(receiver).map(|ty| self.ip.resolve_ty(ty)) {
                    Some(TypeExpr::Named(name) | TypeExpr::Typestate(name, _)) => {
                        name != "StrBuf" && !name.starts_with("Map") && name != "StrMap"
                    }
                    Some(_) => false,
                    None => self.ip.table_names.contains(receiver),
                };
                if keeps {
                    let mut owners = BTreeSet::new();
                    args.iter().for_each(|a| self.of(&a.expr, &mut owners));
                    self.store(receiver, owners);
                }
            }
            Expr::MethodCallExpr { receiver, args, .. } => {
                self.expr(receiver);
                args.iter().for_each(|a| self.expr(&a.expr));
                if let Some(root) = projection_root(receiver) {
                    let mut owners = BTreeSet::new();
                    args.iter().for_each(|a| self.of(&a.expr, &mut owners));
                    self.store(root, owners);
                }
            }
            Expr::Call { args, .. } => {
                args.iter().for_each(|a| self.expr(&a.expr));
                let mut owners = BTreeSet::new();
                args.iter().for_each(|a| self.of(&a.expr, &mut owners));
                for arg in args.iter().filter(|a| a.mode == ParamMode::Mut) {
                    if let Some(root) = projection_root(&arg.expr) {
                        self.store(root, owners.clone());
                    }
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Expr::Unary { expr, .. } | Expr::Try { expr, .. } | Expr::FieldAccess { expr, .. } => {
                self.expr(expr);
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                self.block(then_blk);
                self.block(else_blk);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee);
                let mut owners = BTreeSet::new();
                self.of(scrutinee, &mut owners);
                owners.extend(projection_root(scrutinee).cloned());
                for arm in arms {
                    if let Pattern::Variant {
                        typestate,
                        variant,
                        bind: Some(name),
                        ..
                    } = &arm.pattern
                    {
                        let ty = TypeExpr::Typestate(typestate.clone(), variant.clone());
                        self.types.insert(name.clone(), ty);
                        self.inside.insert(name.clone());
                        self.store(name, owners.clone());
                    }
                    self.expr(&arm.body);
                }
            }
            _ => {}
        }
    }
}
