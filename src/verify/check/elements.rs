//! Who owns the elements of a vector and the values of a map: the container, and nothing else.
use super::*;

/// Whether `method` of a vector or a map keeps the value that it gets.
pub(super) fn keeps_value(method: &str) -> bool {
    matches!(method, "push" | "set")
}

fn plain_field(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool | TypeExpr::F64 | TypeExpr::Str => true,
        TypeExpr::Named(n) => matches!(n.as_str(), "u8" | "u16" | "u32" | "i32" | "f32"),
        _ => false,
    }
}

/// A direct resource, or a plain struct owning direct resources. Keep this test shared
/// by verification and native vector lowering. It limits custom destructors only.
pub(crate) fn simple_vec_resource<'a>(
    s: &StructDef,
    drop_of: impl Fn(&str) -> Option<&'a FnDef>,
    struct_of: impl Fn(&str) -> Option<&'a StructDef>,
    resolve_alias: impl Fn(&TypeExpr) -> TypeExpr,
) -> bool {
    if !s.type_params.is_empty() {
        return false;
    }
    let plain = |s: &StructDef| {
        s.fields
            .iter()
            .all(|field| plain_field(&resolve_alias(&field.ty)))
    };
    if let Some(drop) = drop_of(&s.name) {
        // Only the standard library can create this handle. String getters copy their results.
        if s.name == "JsonDoc" && s.origin_module.as_deref() == Some("<stdlib>/std_json") {
            return drop.origin_module == s.origin_module
                && matches!(s.fields.as_slice(), [field] if field.is_priv && field.name == "raw"
                        && field.ty == TypeExpr::Named("Ptr".into()));
        }
        return plain(s);
    }
    let mut owns_resource = false;
    for field in &s.fields {
        let ty = resolve_alias(&field.ty);
        if plain_field(&ty) {
            continue;
        }
        let TypeExpr::Named(name) = ty else {
            return false;
        };
        if drop_of(&name).is_none()
            || !struct_of(&name).is_some_and(|inner| inner.type_params.is_empty() && plain(inner))
        {
            return false;
        }
        owns_resource = true;
    }
    owns_resource
}

impl Checker<'_> {
    fn simple_resource(&self, elem: &TypeExpr) -> bool {
        let TypeExpr::Named(name) = self.resolve_alias(elem) else {
            return false;
        };
        self.structs.get(name).is_some_and(|s| {
            simple_vec_resource(
                s,
                |name| self.custom_drop(&TypeExpr::Named(name.into())),
                |name| self.structs.get(name),
                |ty| self.resolve_alias(ty).clone(),
            )
        })
    }

    // A custom destructor inside a container also needs the resource checks.
    pub(super) fn contains_resource(&self, ty: &TypeExpr) -> bool {
        let mut seen = BTreeSet::new();
        let pending = std::cell::RefCell::new(vec![ty.clone()]);
        loop {
            let Some(ty) = pending.borrow_mut().pop() else {
                return false;
            };
            if !seen.insert(ty.display()) {
                continue;
            }
            if self.types.has_part(&ty, &|part| {
                if let TypeExpr::Named(name) = part {
                    pending.borrow_mut().extend(parse_dropped_elem_ty(name));
                }
                self.custom_drop(part).is_some()
            }) {
                return true;
            }
        }
    }

    /// Refuses a literal that an `u8` cannot hold as an element of the vector `vec`. Any other
    /// value above 255 stops the program.
    pub(super) fn check_byte_literal(&mut self, value: &Expr, vec: &str, f: &FnDef) {
        let number = match value {
            Expr::IntLit(n, _) => *n,
            Expr::Unary {
                op: UnaryOp::Neg,
                expr,
                ..
            } => match expr.as_ref() {
                Expr::IntLit(n, _) => -*n,
                _ => return,
            },
            _ => return,
        };
        if vec == "Vec<u8>" && !(0..=255).contains(&number) {
            self.error(
                "TYPE_MISMATCH",
                &f.name,
                value.span(),
                format!("integer literal {number} is out of range for u8, which holds 0 to 255"),
                vec![format!("write {} for its low 8 bits", number & 255)],
            );
        }
    }

    pub(super) fn keep_vec_element(
        &mut self,
        e: &Expr,
        elem: &TypeExpr,
        f: &FnDef,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) {
        if self.simple_resource(elem) {
            self.require_drop_effects(elem, f, e.span());
        } else if self.contains_resource(elem) {
            self.error(
                "DROP_IN_VEC",
                &f.name,
                e.span(),
                format!(
                    "a vector cannot own a value of type {} with a custom drop",
                    elem.display()
                ),
                vec!["keep the resource outside the vector and store its index instead".into()],
            );
        }
        self.keep_value(e, elem, f, env, in_contract);
    }

    /// Moves the value of `e` into a container of `elem`. Refuses it if another value still owns
    /// this one.
    pub(super) fn keep_value(
        &mut self,
        e: &Expr,
        elem: &TypeExpr,
        f: &FnDef,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) {
        if in_contract || !self.is_owned_heap_handle_ty(elem) {
            return;
        }
        let var = match Self::peel_transparent_expr(e) {
            Expr::Var(name, _) => Some(name),
            _ => None,
        };
        if self.is_borrowed(e, env) {
            let ty = fmt::type_source(elem);
            let what = match var {
                Some(name) => format!("'{name}' ({ty}), which is only borrowed here"),
                None => format!("a {ty} that another value owns"),
            };
            let is_param = |name: &&String| f.params.iter().any(|p| p.name == **name);
            let take = var.filter(is_param).map(|name| {
                format!("take it over: change parameter '{name}' to `take {name}: {ty}`")
            });
            // Only these vectors have a `slice`, and it needs a value with a name.
            let has_slice = matches!(elem, TypeExpr::Named(n) if matches!(n.as_str(), "Vec" | "Vec<f64>" | "Vec<str>"))
                && matches!(e, Expr::Var(..) | Expr::FieldAccess { .. });
            let slice = has_slice.then(|| {
                let value = fmt::format_expr(e);
                format!("keep a copy: `{value}.slice(0, {value}.len())`")
            });
            let mut advice: Vec<String> = take.into_iter().chain(slice).collect();
            if advice.is_empty() {
                advice.push("make a new value for the container".into());
            }
            self.error(
                "MVS_MOVE_FROM_BORROW",
                &f.name,
                e.span(),
                format!("a container owns its elements, so it cannot keep {what}"),
                advice,
            );
        } else if let Some(name) = var {
            self.mark_var_moved(env, name, e.span());
        }
    }
}
