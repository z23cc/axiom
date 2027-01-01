//! What the value before a method call or an index holds, by the place of the expression.
//!
//! `fix --syntax` needs it, because `v.get(i)` has one new spelling for a list and one for a map. Only
//! the expressions of a `parser::Reading` have a place here: their spans have no line.

use super::*;
use crate::frontend::fmt::type_source;

/// The number of the file, and the range in it.
type Site = (usize, usize, usize);

/// None for a value whose type is not known.
pub(crate) type Sites = BTreeMap<Site, Option<Holds>>;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Holds {
    /// Elements of this type.
    List(String),
    /// Values with this zero value, if their type has one.
    Map(Option<&'static str>),
    /// The new map in a place of this type.
    NewMap(String),
    Other,
}

/// The types of the calls and index expressions in the linked module `m`.
pub(crate) fn site_types(m: &mut Module) -> Sites {
    let mut decls = Decls::of(m);
    decls.sites = Some(RefCell::default());
    desugar_with(m, &decls);
    decls.sites.map(RefCell::into_inner).unwrap_or_default()
}

impl Desugar<'_> {
    fn note(&self, span: Span, holds: Option<Holds>) {
        let Some(sites) = self.decls.sites.as_ref().filter(|_| span.line == 0) else {
            return;
        };
        sites
            .borrow_mut()
            .insert((span.col, span.start, span.end), holds);
    }

    /// Notes the type of the variable `name` in the expression at `span`.
    pub(super) fn note_variable(&self, span: Span, name: &str) {
        match self.in_scope(name) {
            Some(ty) => self.note_value(span, ty.as_ref()),
            // A table or a type.
            None => self.note(span, Some(Holds::Other)),
        }
    }

    pub(super) fn note_value(&self, span: Span, ty: Option<&TypeExpr>) {
        if self.decls.sites.is_some() {
            self.note(span, ty.and_then(|ty| self.holds(ty)));
        }
    }

    /// Notes the type of the elements of the new list at `span`.
    pub(super) fn note_elements(&self, span: Span, ty: &TypeExpr) {
        self.note(span, Some(Holds::List(type_source(ty))));
    }

    /// Notes the type that its place gives to the new map at `span`.
    pub(super) fn note_new_map(&self, span: Span, place: Option<&TypeExpr>) {
        if self.decls.sites.is_none() {
            return;
        }
        let place = place.map(|ty| self.known(self.decls.types.resolve(&self.follow(ty).0)));
        if let Some(TypeExpr::Named(name)) = place
            && let Some((key, value)) = parse_map_kv_tys(&name)
            && [&key, &value].iter().all(|ty| open_vars(ty).is_empty())
        {
            let text = format!("Map<{}, {}>", type_source(&key), type_source(&value));
            self.note(span, Some(Holds::NewMap(text)));
        }
    }

    fn holds(&self, ty: &TypeExpr) -> Option<Holds> {
        let types = &self.decls.types;
        let (ty, _) = self.follow(ty);
        let ty = self.known(types.resolve(&ty));
        if as_var(&ty).is_some() {
            return None;
        }
        let TypeExpr::Named(name) = &ty else {
            return Some(Holds::Other);
        };
        if let Some((_, value)) = parse_map_kv_tys(name) {
            return Some(Holds::Map(match types.resolve(&value) {
                TypeExpr::U64 | TypeExpr::I64 => Some("0"),
                TypeExpr::F64 => Some("0.0"),
                TypeExpr::Bool => Some("false"),
                TypeExpr::Str => Some("\"\""),
                _ => None,
            }));
        }
        Some(match vec_elem_ty(name) {
            Some(elem) => Holds::List(type_source(&elem)),
            None => Holds::Other,
        })
    }
}
