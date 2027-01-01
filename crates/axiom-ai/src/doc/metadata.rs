//! Modes describe the declaration only. Explicit `mut` and `take` win.
//! Read parameters are `borrowed` for built-in containers (including wrapped
//! types and unions containing one), otherwise `value`. Fields are stored
//! values. We do not resolve aliases, infer drop glue or invent lifetimes.

use super::{Metadata, Parameter};
use crate::ast::{FieldDef, FnDef, Item, Param, ParamMode, TraitMethodSig, TypeExpr};
use crate::fmt::{clause_source, type_source};
use crate::opt::drop_pass::is_container;

fn reads_container(ty: &TypeExpr) -> bool {
    match ty {
        TypeExpr::Named(name) => is_container(name),
        TypeExpr::Tainted(inner) | TypeExpr::Secret(_, inner) => reads_container(inner),
        TypeExpr::Union(types) => types.iter().any(reads_container),
        _ => false,
    }
}

fn signature(params: &[Param], ret: &TypeExpr, uses: &[String]) -> Metadata {
    Metadata {
        parameters: params
            .iter()
            .map(|p| Parameter {
                name: p.name.clone(),
                ty: type_source(&p.ty),
                mode: match p.mode {
                    ParamMode::Mut => "mut",
                    ParamMode::Take => "take",
                    ParamMode::Read if reads_container(&p.ty) => "borrowed",
                    ParamMode::Read => "value",
                }
                .into(),
            })
            .collect(),
        returns: Some(type_source(ret)),
        effects: uses.to_vec(),
        ..Metadata::default()
    }
}

pub fn method(f: &FnDef) -> Metadata {
    Metadata {
        type_parameters: f.type_params.clone(),
        bounds: f
            .type_bounds
            .iter()
            .map(|(param, bound)| format!("{param}: {bound}"))
            .collect(),
        requires: f.requires.iter().map(clause_source).collect(),
        ensures: f
            .ensures
            .iter()
            .map(|expr| {
                let clause = clause_source(expr);
                match &f.ensures_bind {
                    Some(name) => format!("|{name}| {clause}"),
                    None => clause,
                }
            })
            .collect(),
        fails: f.fails.clone(),
        decreases: f.decreases.iter().map(clause_source).collect(),
        ..signature(&f.params, &f.ret_ty, &f.uses)
    }
}

pub(crate) fn trait_method(f: &TraitMethodSig) -> Metadata {
    signature(&f.params, &f.ret_ty, &f.uses)
}

fn fields<'a>(
    defs: &'a [FieldDef],
    variant: Option<&'a str>,
) -> impl Iterator<Item = Parameter> + 'a {
    defs.iter()
        .filter(|field| !field.is_priv)
        .map(move |field| Parameter {
            name: match variant {
                Some(v) => format!("{v}.{}", field.name),
                None => field.name.clone(),
            },
            ty: type_source(&field.ty),
            mode: "value".into(),
        })
}

pub fn item(item: &Item) -> Metadata {
    match item {
        Item::Fn(f) => method(f),
        Item::ExternFn(f) => signature(&f.params, &f.ret_ty, f.uses.as_deref().unwrap_or_default()),
        Item::Struct(s) => Metadata {
            type_parameters: s.type_params.clone(),
            fields: fields(&s.fields, None).collect(),
            ..Metadata::default()
        },
        Item::Table(t) => Metadata {
            fields: fields(&t.fields, None).collect(),
            ..Metadata::default()
        },
        Item::Typestate(t) => Metadata {
            type_parameters: t.type_params.clone(),
            fields: t
                .variants
                .iter()
                .flat_map(|v| fields(&v.fields, Some(&v.name)))
                .collect(),
            ..Metadata::default()
        },
        Item::Impl(i) => Metadata {
            type_parameters: i.type_params.clone(),
            ..Metadata::default()
        },
        Item::Effect(_) | Item::Test(_) | Item::Trait(_) | Item::TypeAlias(_) => {
            Metadata::default()
        }
    }
}
