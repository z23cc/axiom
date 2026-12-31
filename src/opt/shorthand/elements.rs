//! A container keeps the condition of its elements.
//!
//! A check of each element of a `Vec<u64>` that becomes a `Vec<Pct>` would cost a walk over the
//! vector. The other way, a `Vec<Pct>` with a second name of type `Vec<u64>` would take any number.
//! So neither is the other.

use super::places::VALUE;
use super::*;

impl Desugar<'_> {
    /// Refuses a value of type `found` in a place of type `ty`, if a container in it gets elements
    /// with other conditions.
    pub(super) fn check_elements(&mut self, ty: &TypeExpr, found: Option<&TypeExpr>, span: Span) {
        if self.refinements.is_none() {
            return;
        }
        let ty = self.known(ty);
        let found = match found {
            Some(found) => self.known(found),
            None => self.decls.types.without_aliases(&ty),
        };
        if self.keeps_elements(&found, &ty) {
            return;
        }
        let (found, ty) = (found.display(), ty.display());
        self.error(
            "ELEMENT_CONDITION_MISMATCH",
            span,
            format!("a value of type {found} cannot get into a place of type {ty}, because a container keeps the condition of its elements"),
            format!("make a new container of the right type, and put each element into it in a loop, or declare the value as {ty} from the start"),
        );
    }

    /// The type of `receiver.method()` in a place of type `place`, if it makes an empty container.
    pub(super) fn empty_container(
        &self,
        receiver: &str,
        method: &str,
        place: Option<&TypeExpr>,
    ) -> Option<TypeExpr> {
        let place = self.known(place.filter(|_| self.refinements.is_some())?);
        let is_new = matches!(method, "new" | "with_capacity");
        let (base, _) = elements(self.decls.types.resolve(&place))?;
        (is_new && base == base_name(receiver)).then_some(place)
    }

    /// The type of `method` of a value of type `owner`, if it returns a vector of the elements, the
    /// keys or the values of it.
    pub(super) fn taken_elements(&self, owner: &TypeExpr, method: &str) -> Option<TypeExpr> {
        self.refinements?;
        let (base, args) = elements(self.decls.types.resolve(owner))?;
        match (base.as_str(), method) {
            ("Vec", "slice" | "filter") => {
                Some(TypeExpr::Named(format!("Vec<{}>", args[0].display())))
            }
            ("Map", "keys") => Some(crate::verify::expr_ty::map_elem_vec_ty(&args[0])),
            ("Map", "values") => Some(crate::verify::expr_ty::map_elem_vec_ty(&args[1])),
            _ => None,
        }
    }

    fn keeps_elements(&self, found: &TypeExpr, ty: &TypeExpr) -> bool {
        let plain = |ty| unlabelled(&self.decls.place_ty(self.decls.types.resolve(ty)));
        let (found, ty) = (plain(found), plain(ty));
        if found == ty {
            return true;
        }
        if let TypeExpr::Union(types) = &ty {
            let mut types = types.iter().filter(|ty| self.fits(&found, ty).is_some());
            return types.all(|ty| self.keeps_elements(&found, ty));
        }
        let (Some((base, from)), Some((other, to))) = (elements(&found), elements(&ty)) else {
            return true;
        };
        // The checker compares function types.
        if base != other || base == "Fn" {
            return true;
        }
        let mut parts: Vec<(&[String], &[FieldDef])> = Vec::new();
        if let Some((type_params, fields)) = self.decls.structs.get(&base) {
            parts.push((type_params, fields));
        }
        if let Some(def) = self.decls.enums.get(&base) {
            let variants = def.variants.iter();
            parts.extend(variants.map(|v| (&def.type_params[..], &v.fields[..])));
        }
        let is_deep = |(type_params, fields): &(&[String], &[FieldDef])| {
            self.holds_itself(&base, type_params, fields)
        };
        if parts.is_empty() || parts.iter().any(is_deep) {
            return from
                .iter()
                .zip(&to)
                .all(|(a, b)| self.has_same_conditions(a, b));
        }
        parts.into_iter().all(|(type_params, fields)| {
            let [from, to] = [&from, &to].map(|args| -> Subst {
                type_params
                    .iter()
                    .cloned()
                    .zip(args.iter().cloned())
                    .collect()
            });
            fields.iter().all(|field| {
                let [from, to] = [&from, &to].map(|subst| subst_type_expr(&field.ty, subst));
                self.keeps_elements(&from, &to)
            })
        })
    }

    fn has_same_conditions(&self, a: &TypeExpr, b: &TypeExpr) -> bool {
        if self.conditions(a, VALUE) != self.conditions(b, VALUE) {
            return false;
        }
        let args = |ty| elements(&unlabelled(self.decls.types.resolve(ty)));
        match (args(a), args(b)) {
            (Some((_, a)), Some((_, b))) => a
                .iter()
                .zip(&b)
                .all(|(a, b)| self.has_same_conditions(a, b)),
            _ => true,
        }
    }
}

/// The name of a generic type, and its type arguments. `Vec` is a `Vec<u64>`.
fn elements(ty: &TypeExpr) -> Option<(String, Vec<TypeExpr>)> {
    let name = ty.display();
    match name.as_str() {
        "Vec" | "Channel" => Some((name, vec![TypeExpr::U64])),
        "Map" => Some((name, vec![TypeExpr::U64; 2])),
        _ => parse_generic_inst_str(&name),
    }
}
