//! Whether the program says what the elements of a vector are. A vector gets the elements `u64`
//! when nothing says so, and only a signed value shows that this was wrong: every engine would keep
//! its bits and read them as a large number.
use super::*;
use crate::frontend::parser::pattern_binds;

/// The variables that a block or a pattern inside of the value makes, and whether nobody wrote the
/// type of each one.
type Locals = BTreeMap<String, bool>;

impl Checker<'_> {
    /// Whether nobody wrote the type of the elements in `value`: neither an annotation, nor
    /// `Vec<u64>.new()`, nor the declaration of a parameter, a field or a result. What is not known
    /// to be written counts as not written.
    pub(super) fn has_unwritten_elems(
        &self,
        value: &Expr,
        env: &BTreeMap<String, VarInfo>,
    ) -> bool {
        self.is_unwritten(value, env, &Locals::new())
    }

    /// Whether `vector` holds `u64` only because nobody wrote what it holds, and gets the signed
    /// type `found`.
    pub(super) fn loses_sign(
        &self,
        (vector, elem): (&Expr, &TypeExpr),
        found: &TypeExpr,
        env: &BTreeMap<String, VarInfo>,
    ) -> bool {
        self.resolve_alias(elem) == &TypeExpr::U64
            && (self.resolve_alias(found) == &TypeExpr::I64
                || matches!(found,TypeExpr::Named(name) if self.active_type_params.contains(name)))
            && self.has_unwritten_elems(vector, env)
    }

    /// Refuses the `i64` `value` as an element of the `u64` vector `vector`, and says whether it did.
    /// `loses_sign` has the vector whose type nobody wrote.
    pub(super) fn refuse_signed_elem(
        &mut self,
        value: &Expr,
        (vector, elem): (&Expr, &TypeExpr),
        found: &TypeExpr,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) -> bool {
        let loses = self.resolve_alias(elem) == &TypeExpr::U64
            && self.resolve_alias(found) == &TypeExpr::I64
            && !self.has_unwritten_elems(vector, env);
        if loses {
            self.refuse_sign(value, ("i64", "u64"), f);
        }
        loses
    }

    fn is_unwritten(&self, value: &Expr, env: &BTreeMap<String, VarInfo>, locals: &Locals) -> bool {
        let of = |e: &Expr| self.is_unwritten(e, env, locals);
        let of_var = |name: &str| {
            let local = locals.get(name).copied();
            local.unwrap_or_else(|| env.get(name).is_none_or(|var| var.unwritten_elems))
        };
        let any_arg = |args: &[CallArg]| args.iter().any(|arg| of(&arg.expr));
        let any_field = |fields: &[(String, Expr)]| fields.iter().any(|(_, e)| of(e));
        match value.transparent() {
            Expr::Var(name, _) => of_var(name),
            // An element of a container that has containers.
            Expr::TableIndex { table, .. } => of_var(table),
            Expr::FieldAccess { expr, .. }
            | Expr::Try { expr, .. }
            | Expr::Old(expr, _)
            | Expr::Handle { body: expr, .. } => of(expr),
            // The type of a part is in the declaration, except for a type parameter.
            Expr::StructLit { name, fields, .. } => {
                let is_tuple = |def: &StructDef| def.fields.iter().any(|f| f.name == "_0");
                let declared = self.structs.get(name).filter(|def| !is_tuple(def));
                is_inferred(name, declared.map(|def| &def.type_params)) && any_field(fields)
            }
            Expr::VariantLit {
                typestate, fields, ..
            } => {
                let declared = self.typestates.get(typestate);
                is_inferred(typestate, declared.map(|def| &def.type_params)) && any_field(fields)
            }
            // So is the type of a result.
            Expr::Call { callee, args, .. } => match self.fns.get(callee) {
                _ if env.contains_key(callee) => true,
                Some(callee) => {
                    !callee.type_params.is_empty()
                        && callee.ret_ty != TypeExpr::Named("Vec".into())
                        && any_arg(args)
                }
                None => any_arg(args),
            },
            Expr::MethodCall {
                receiver, method, ..
            } => match env.get(receiver) {
                Some(var) => self.gives_unwritten(&var.ty, method, || of_var(receiver)),
                None if locals.contains_key(receiver) => of_var(receiver),
                None => matches!(receiver.as_str(), "Vec" | "Map" | "Channel" | "Range"),
            },
            Expr::MethodCallExpr { receiver, .. } => of(receiver),
            Expr::TierRpc { body, .. } => self.has_unwritten_tail(body, env, locals),
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => {
                self.has_unwritten_tail(then_blk, env, locals)
                    || self.has_unwritten_tail(else_blk, env, locals)
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let unwritten = of(scrutinee);
                arms.iter().any(|arm| {
                    let mut locals = locals.clone();
                    let names = pattern_binds(&arm.pattern).into_iter();
                    locals.extend(names.map(|name| (name.to_string(), unwritten)));
                    self.is_unwritten(&arm.body, env, &locals)
                })
            }
            _ => true,
        }
    }

    fn has_unwritten_tail(
        &self,
        block: &Block,
        env: &BTreeMap<String, VarInfo>,
        locals: &Locals,
    ) -> bool {
        let mut locals = locals.clone();
        for stmt in &block.stmts {
            if let Stmt::Let {
                name, ty, value, ..
            } = stmt
            {
                let unwritten = ty.is_none() && self.is_unwritten(value, env, &locals);
                locals.insert(name.clone(), unwritten);
            }
        }
        let tail = block.tail.as_deref();
        tail.is_some_and(|tail| self.is_unwritten(tail, env, &locals))
    }

    /// Whether nobody wrote the elements of what `method` of a value of type `ty` returns.
    fn gives_unwritten(&self, ty: &TypeExpr, method: &str, of_value: impl Fn() -> bool) -> bool {
        match self.resolve_alias(ty) {
            TypeExpr::Named(name) | TypeExpr::Typestate(name, _)
                if (self.impl_methods).contains_key(&(name.clone(), method.to_string())) =>
            {
                false
            }
            _ => of_value(),
        }
    }
}

/// Whether the values decide the types of the parts of `name`: it has type parameters, or is a copy
/// for the types of some values.
fn is_inferred(name: &str, type_params: Option<&Vec<String>>) -> bool {
    name.contains('$') || type_params.is_none_or(|params| !params.is_empty())
}
