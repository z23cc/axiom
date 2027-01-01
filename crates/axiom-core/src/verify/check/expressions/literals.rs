//! The literals of structs, variants and vectors.
use super::super::*;
use crate::verify::expr_ty::{literal_ty, signed_int_vector, vec_elem_ty};

fn is_integer_vector(ty: &TypeExpr) -> bool {
    let TypeExpr::Named(name) = ty else {
        return false;
    };
    match vec_elem_ty(name) {
        Some(TypeExpr::I64 | TypeExpr::U64) => true,
        Some(inner) => is_integer_vector(&inner),
        None => false,
    }
}

/// A struct or a variant that a literal makes.
struct Made<'a> {
    /// "struct" or "variant".
    kind: &'a str,
    name: &'a str,
    fields: &'a [FieldDef],
}

impl Checker<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::verify::check) fn check_struct_lit(
        &mut self,
        name: &str,
        given: &[(String, Expr)],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> TypeExpr {
        let def = self.structs.get(name).cloned();
        if let Some(def) = &def {
            if !Self::same_module(&f.origin_module, &def.origin_module)
                && let Some(field) = def.fields.iter().find(|field| field.is_priv)
            {
                self.error(
                    "PRIVATE_FIELD_ACCESS",
                    &f.name,
                    span,
                    format!(
                        "cannot construct struct '{name}' with private field '{}' outside its defining module",
                        field.name
                    ),
                    vec![format!("use a public constructor method on '{name}'")],
                );
            }
        } else {
            let message = format!("undefined struct '{name}'");
            self.error("UNKNOWN_STRUCT", &f.name, span, message, vec![]);
        }
        let made = def.as_ref().map(|def| Made {
            kind: "struct",
            name,
            fields: &def.fields,
        });
        self.check_field_inits(made, given, span, f, active_tier, env, in_contract);
        TypeExpr::Named(name.into())
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::verify::check) fn check_variant_lit(
        &mut self,
        (typestate, variant): (&str, &str),
        given: &[(String, Expr)],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> TypeExpr {
        let def = self.typestates.get(typestate).cloned();
        let mut variants = def.iter().flat_map(|def| &def.variants);
        let known = variants.find(|known| known.name == variant);
        if def.is_none() {
            let message = format!("undefined typestate '{typestate}'");
            self.error("UNKNOWN_TYPESTATE", &f.name, span, message, vec![]);
        } else if known.is_none() {
            let message = format!("typestate '{typestate}' has no variant '{variant}'");
            self.error("UNKNOWN_VARIANT", &f.name, span, message, vec![]);
        } else if given.is_empty() && env.contains_key(typestate) {
            // The parser treats Upper.Upper as a unit variant before bindings are known.
            self.error(
                "AMBIGUOUS_NAME",
                &f.name,
                span,
                format!(
                    "ambiguous `{typestate}.{variant}`: `{typestate}` names both a value and a type"
                ),
                vec![format!("rename the variable `{typestate}`")],
            );
        }
        let name = format!("{typestate}.{variant}");
        let made = known.map(|known| Made {
            kind: "variant",
            name: &name,
            fields: &known.fields,
        });
        self.check_field_inits(made, given, span, f, active_tier, env, in_contract);
        if def.is_some_and(|def| def.is_linear) && !in_contract {
            self.move_last_states((typestate, variant), given, span, f, env);
        }
        TypeExpr::Typestate(typestate.into(), variant.into())
    }

    /// Checks the fields that a literal gives to `made`. Each value is checked, also if there is no
    /// field for it.
    #[allow(clippy::too_many_arguments)]
    fn check_field_inits(
        &mut self,
        made: Option<Made<'_>>,
        given: &[(String, Expr)],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) {
        let mut seen = BTreeSet::new();
        for (name, value) in given {
            let mut fields = made.iter().flat_map(|made| made.fields);
            let field = fields.find(|field| field.name == *name);
            let expected = field.map(|field| &field.ty);
            let found = self.check_expr(value, f, active_tier, env, expected, in_contract);
            let Some(made) = &made else {
                continue;
            };
            let Made { kind, name: of, .. } = made;
            if !seen.insert(name) {
                let message = format!("duplicate field '{name}' in {kind} literal '{of}'");
                self.error("DUPLICATE_FIELD", &f.name, value.span(), message, vec![]);
            }
            let Some(expected) = expected else {
                let message = format!("{kind} '{of}' has no field '{name}'");
                self.error("UNKNOWN_FIELD", &f.name, span, message, vec![]);
                continue;
            };
            if !self.type_assignable(&found, expected) {
                let advice = self.take_out_advice(&found, Some(expected));
                let (expects, found) = (expected.display(), found.display());
                let message = format!("field '{of}.{name}' expects {expects}, found {found}");
                let advice = advice.into_iter().collect();
                self.error("TYPE_MISMATCH", &f.name, value.span(), message, advice);
            }
            if !in_contract {
                let place = format!("into '{of}.{name}'");
                self.take_value(value, expected, Goes::To(&place), f, env);
            }
        }
        let Some(Made { kind, name, fields }) = made else {
            return;
        };
        for field in fields.iter().filter(|field| !seen.contains(&field.name)) {
            let message = format!("missing field '{}' in {kind} literal '{name}'", field.name);
            let advice = vec![format!("provide `{}: ...`", field.name)];
            self.error("MISSING_FIELD", &f.name, span, message, advice);
        }
    }

    /// Moves the values of a linear typestate that a new `variant` of it follows: those that the
    /// fields of the new one read. If the function still has only one value, it does not have to be
    /// read by a variant without fields, or in a function that returns the typestate.
    fn move_last_states(
        &mut self,
        (typestate, variant): (&str, &str),
        given: &[(String, Expr)],
        span: Span,
        f: &FnDef,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        let is_state =
            |ty: &TypeExpr| matches!(ty, TypeExpr::Typestate(name, _) if name == typestate);
        let mut last: Vec<String> = env
            .iter()
            .filter(|(_, var)| var.owned && !var.moved && is_state(&var.ty))
            .filter(
                |(_, var)| !matches!(&var.ty, TypeExpr::Typestate(_, state) if state == variant),
            )
            .map(|(name, _)| name.clone())
            .collect();
        let mut read = BTreeSet::new();
        for (_, value) in given {
            collect_free_vars_expr(value, &BTreeSet::new(), &mut read);
        }
        let returns_state = match self.resolve_alias(&f.ret_ty) {
            TypeExpr::Union(types) => types.iter().any(is_state),
            ty => is_state(ty),
        };
        if last.len() != 1 || !(returns_state || given.is_empty()) {
            last.retain(|name| read.contains(name));
        }
        for name in last {
            self.mark_var_moved(env, &name, span);
        }
    }

    /// Checks the elements of `literal` like values that `push` puts into the `expected` vector.
    /// Without one, infer signed integer literals together before falling back to the first element.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::verify::check) fn check_vec_lit(
        &mut self,
        literal: &Expr,
        elems: &[Expr],
        expected: Option<&TypeExpr>,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> TypeExpr {
        let mut vec = expected
            .and_then(|ty| self.types.expected_vector(ty))
            .map(|(name, _)| name.to_owned())
            .or_else(|| signed_int_vector(elems));
        // A type chosen by the first element must not authorize a change of sign.
        let inferred_from_first = vec.is_none();
        let mut is_known = vec.is_some();
        for value in elems {
            let elem = vec.as_deref().and_then(vec_elem_ty);
            // Infer nonempty integer rows independently. A sibling is not an annotation.
            let expected = elem.as_ref().filter(|ty| {
                !(inferred_from_first
                    && matches!(value, Expr::VecLit { elems, .. } if !elems.is_empty())
                    && is_integer_vector(ty))
            });
            let found = self.check_expr(value, f, active_tier, env, expected, in_contract);
            self.keep_vec_element(value, &found, f, env, in_contract);
            let is_guess = Self::is_guessed_ty(value, &found, env);
            let name = vec.get_or_insert_with(|| {
                is_known = !is_guess;
                let is_variant = |name: &str, variant: &str| {
                    let def = self.typestates.get(name);
                    def.is_some_and(|def| def.variants.iter().any(|v| v.name == variant))
                };
                literal_ty(self.resolve_alias(&found), is_variant).display()
            });
            self.check_byte_literal(value, name, f);
            let elem = elem.or_else(|| vec_elem_ty(name));
            let fits = |elem| self.vec_takes(&found, elem, false);
            if !is_known || is_guess {
                continue;
            }
            if inferred_from_first
                && matches!(
                    (elem.as_ref(), self.resolve_alias(&found)),
                    (Some(TypeExpr::I64), TypeExpr::U64) | (Some(TypeExpr::U64), TypeExpr::I64)
                )
            {
                self.error(
                    "TYPE_MISMATCH",
                    &f.name,
                    value.span(),
                    "mixing i64 and u64 requires an explicit vector type".into(),
                    vec![
                        "choose Vec<i64> for signed elements or Vec<u64> for unsigned elements"
                            .into(),
                    ],
                );
            } else if matches!(
                (elem.as_ref(), self.resolve_alias(&found)),
                (Some(TypeExpr::U64), TypeExpr::I64)
            ) {
                self.refuse_sign(value, ("i64", "u64"), f);
            } else if !elem.as_ref().is_some_and(fits) {
                self.refuse_elem((literal, name), &found, f, value.span());
            }
        }
        TypeExpr::Named(vec.unwrap_or("Vec".into()))
    }
}
