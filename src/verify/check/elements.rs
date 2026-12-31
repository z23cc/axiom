//! Who owns the elements of a vector and the values of a map: the container, and nothing else.
use super::*;

/// Whether `method` of a vector or a map keeps the value that it gets.
pub(super) fn keeps_value(method: &str) -> bool {
    matches!(method, "push" | "set")
}

impl Checker<'_> {
    fn simple_resource(&self, elem: &TypeExpr) -> bool {
        let TypeExpr::Named(name) = self.resolve_alias(elem) else {
            return false;
        };
        let (Some(drop), Some(s)) = (self.custom_drop(elem), self.structs.get(name)) else {
            return false;
        };
        if !s.type_params.is_empty() {
            return false;
        }
        // Json.parse wraps the private pointer in a shared ForeignPtr. Drop takes it
        // once, and the interpreter copies strings returned by document getters.
        if name == "JsonDoc" && s.origin_module.as_deref() == Some("<stdlib>/std_json") {
            return drop.origin_module == s.origin_module
                && matches!(s.fields.as_slice(), [field] if field.is_priv && field.name == "raw"
                    && field.ty == TypeExpr::Named("Ptr".into()));
        }
        s.fields
            .iter()
            .all(|field| match self.resolve_alias(&field.ty) {
                TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool | TypeExpr::F64 | TypeExpr::Str => {
                    true
                }
                TypeExpr::Named(n) => {
                    matches!(n.as_str(), "u8" | "u16" | "u32" | "i32" | "f32")
                }
                _ => false,
            })
    }

    // Fields can hide further containers. An outer vector does not release their contents.
    fn contains_resource(&self, ty: &TypeExpr) -> bool {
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
            self.interpreter_only.get_or_insert_with(|| Diagnostic {
                code: "DROP_IN_VEC".into(),
                severity: "ERROR".into(),
                symbol: f.name.clone(),
                line: e.span().line,
                col: e.span().col,
                message: format!(
                    "only the interpreter can drop elements of Vec<{}>",
                    elem.display()
                ),
                suggestions: vec!["run the program without --jit".into()],
                auto_patches: Vec::new(),
            });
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
