use super::*;
use crate::opt::generic_types::unlabelled;
use crate::verify::expr_ty::container_elem_ty;

/// What an operation does with a key.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum KeyUse {
    Stored,
    LookedUp,
}

impl Checker<'_> {
    /// The type of the map that `receiver.method()` makes. Every map comes from here, so no engine
    /// sees a key that it cannot compare.
    pub(super) fn new_map_ty(
        &mut self,
        receiver: &str,
        method: &str,
        expected: Option<&TypeExpr>,
        f: &FnDef,
        span: Span,
    ) -> TypeExpr {
        let name = match (receiver, expected) {
            ("Map", Some(TypeExpr::Named(n))) if n.starts_with("Map<") || n == "StrMap" => n,
            _ => receiver,
        };
        let Some((key, _)) = parse_map_kv_tys(name) else {
            return TypeExpr::Named(name.into());
        };
        match unlabelled(self.resolve_alias(&key)) {
            // The engines make a map of integers for `Map.new()` / `Map.with_capacity()`.
            TypeExpr::Str if receiver == "Map" => {
                let name = crate::fmt::type_source(&TypeExpr::Named(name.into()));
                self.error_with_fix(
                    "UNSUPPORTED_MAP_KEY",
                    &f.name,
                    span,
                    format!("`Map.{method}()` makes a map with integer keys, not a {name}"),
                    vec![format!("write `{name}.{method}()`")],
                    Some(crate::parser::QuickFix {
                        span,
                        replacement: name.replacen(',', ", ", 1),
                    }),
                );
            }
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool | TypeExpr::Str | TypeExpr::Key(_) => {}
            // The copies of a generic function are checked with the types it gets.
            TypeExpr::Named(n) if self.active_type_params.contains(&n) => {}
            _ => self.error(
                "UNSUPPORTED_MAP_KEY",
                &f.name,
                span,
                format!("the keys of a Map cannot have the type {}", key.display()),
                vec!["use u64, i64, bool, str or Key<T>".into()],
            ),
        }
        TypeExpr::Named(name.into())
    }

    /// Checks `index` in `container[index]`.
    pub(super) fn check_index(
        &mut self,
        (index, key_use): (&Expr, KeyUse),
        container: Option<&TypeExpr>,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> TypeExpr {
        let map = match container {
            Some(TypeExpr::Named(n)) => parse_map_kv_tys(n),
            _ => None,
        };
        match map {
            Some((key_ty, _)) => {
                let key = (index, key_use);
                self.check_map_key(key, &key_ty, f, active_tier, env, in_contract)
            }
            None => {
                let found = self.check_expr(index, f, active_tier, env, None, in_contract);
                // `v[i]` takes the same index as `v.get(i)`.
                let vector = container.filter(|ty| container_elem_ty(ty).is_some());
                if let Some(op) = vector.and_then(|_| builtins::lookup("Vec", "get", false)) {
                    self.check_op_arg(op, 0, index, &found, f, env);
                }
                found
            }
        }
    }

    /// Checks `key` as the key of a map with keys of type `key_ty`, and gives its type.
    fn check_map_key(
        &mut self,
        (key, key_use): (&Expr, KeyUse),
        key_ty: &TypeExpr,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> TypeExpr {
        let found = self.check_expr(key, f, active_tier, env, Some(key_ty), in_contract);
        let fits = match key_use {
            KeyUse::Stored => self.type_assignable(&found, key_ty),
            // No label gets into the map.
            KeyUse::LookedUp => {
                let found = unlabelled(self.resolve_alias(&found));
                self.type_assignable(&found, &unlabelled(self.resolve_alias(key_ty)))
            }
        };
        if !fits {
            self.error(
                "TYPE_MISMATCH",
                &f.name,
                key.span(),
                format!(
                    "Map key type mismatch: expected {}, found {}",
                    key_ty.display(),
                    found.display()
                ),
                vec![],
            );
        }
        found
    }

    /// Checks the arguments of `method` on a map from `key_ty` to `value_ty`, and gives their types.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_map_args(
        &mut self,
        method: &str,
        args: &[CallArg],
        (key_ty, value_ty): (&TypeExpr, &TypeExpr),
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> Vec<TypeExpr> {
        if let Some(op) = builtins::lookup("Map", method, false).filter(|op| op.name == "reserve") {
            return self.check_op_args(op, args, f, active_tier, env, in_contract);
        }
        let key_use = match method {
            // Which keys are left says which key was removed.
            "set" | "remove" => KeyUse::Stored,
            _ => KeyUse::LookedUp,
        };
        let mut types = Vec::new();
        if let Some(a) = args.first() {
            let key = (&a.expr, key_use);
            types.push(self.check_map_key(key, key_ty, f, active_tier, env, in_contract));
        }
        for a in args.iter().skip(1) {
            let found = self.check_expr(&a.expr, f, active_tier, env, Some(value_ty), in_contract);
            types.push(found.clone());
            if elements::keeps_value(method) {
                self.keep_value(&a.expr, value_ty, f, env, in_contract);
            }
            if (key_use == KeyUse::Stored || method == "get_or")
                && !self.type_assignable(&found, value_ty)
            {
                self.error(
                    "TYPE_MISMATCH",
                    &f.name,
                    a.span,
                    format!(
                        "Map value type mismatch: expected {}, found {}",
                        value_ty.display(),
                        found.display()
                    ),
                    vec![],
                );
            }
        }
        types
    }
}
