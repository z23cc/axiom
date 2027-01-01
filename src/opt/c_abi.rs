//! What C sees of an `extern fn`. Inside Axiom a `u32` is a `u64` and an `f32` is an `f64`, so the
//! C types are read from the declaration before any pass replaces its aliases.

use super::generic_types::parse_generic_inst_str;
use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet};

impl CType {
    /// The least and the greatest integer that this type can hold, if that is not all of a word.
    pub(crate) fn range(self) -> Option<(i64, i64)> {
        match self {
            CType::U8 => Some((0, u8::MAX.into())),
            CType::U16 => Some((0, u16::MAX.into())),
            CType::U32 => Some((0, u32::MAX.into())),
            CType::I32 => Some((i32::MIN.into(), i32::MAX.into())),
            CType::Bool | CType::F32 | CType::Word | CType::Aggregate => None,
        }
    }

    /// The integer that a register with `word` holds for this type.
    pub(crate) fn narrow(self, word: u64) -> u64 {
        match self {
            CType::U8 => (word as u8).into(),
            CType::U16 => (word as u16).into(),
            CType::U32 => (word as u32).into(),
            CType::I32 => i64::from(word as i32) as u64,
            CType::Bool | CType::F32 | CType::Word | CType::Aggregate => word,
        }
    }
}

impl CSignature {
    pub(crate) fn has_aggregate(&self) -> bool {
        self.has(CType::Aggregate)
    }

    /// The direct back ends pass a number to C as 64 bits.
    pub(crate) fn refuse_f32(&self, callee: &str) -> Result<(), String> {
        if self.has(CType::F32) {
            return Err(format!(
                "extern fn `{callee}` has an `f32`, which only the LLVM back end can pass to C — use `axiom build`"
            ));
        }
        Ok(())
    }

    fn has(&self, c: CType) -> bool {
        self.ret == c || self.params.contains(&c)
    }
}

pub(crate) fn resolve_c_signatures(m: &mut Module) {
    let types = Declared::of(m);
    let signature = |f: &ExternFnDef| CSignature {
        params: f.params.iter().map(|p| types.c_type(&p.ty)).collect(),
        ret: types.c_type(&f.ret_ty),
    };
    let found: Vec<_> = m
        .items
        .iter()
        .map(|item| match item {
            Item::ExternFn(f) if f.c_signature.is_none() => Some(signature(f)),
            _ => None,
        })
        .collect();
    for (item, found) in m.items.iter_mut().zip(found) {
        if let (Item::ExternFn(f), Some(found)) = (item, found) {
            f.c_signature = Some(found);
        }
    }
}

struct Declared {
    aliases: BTreeMap<String, TypeExpr>,
    aggregates: BTreeSet<String>,
}

impl Declared {
    fn of(m: &Module) -> Self {
        let mut types = Declared {
            aliases: BTreeMap::new(),
            aggregates: BTreeSet::new(),
        };
        for item in &m.items {
            match item {
                Item::TypeAlias(a) => {
                    types.aliases.insert(a.name.clone(), a.base_ty.clone());
                }
                Item::Struct(StructDef { name, .. })
                | Item::Typestate(TypestateDef { name, .. })
                | Item::Table(TableDef { name, .. }) => {
                    types.aggregates.insert(name.clone());
                }
                _ => {}
            }
        }
        types
    }

    fn c_type(&self, declared: &TypeExpr) -> CType {
        let mut ty = declared;
        let mut compact = None;
        // An alias that names itself has no type. `check` refuses it.
        for _ in 0..=self.aliases.len() {
            ty = match ty {
                TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => inner,
                TypeExpr::Named(name) => {
                    let Some(base) = self.aliases.get(name) else {
                        break;
                    };
                    compact = compact.or(compact_type(name));
                    base
                }
                _ => break,
            };
        }
        match (ty, compact) {
            // A program can give one of these names to a type of its own.
            (TypeExpr::U64, Some((TypeExpr::U64, c)))
            | (TypeExpr::I64, Some((TypeExpr::I64, c)))
            | (TypeExpr::F64, Some((TypeExpr::F64, c))) => c,
            (TypeExpr::Bool, _) => CType::Bool,
            (TypeExpr::Typestate(..) | TypeExpr::Union(_), _) => CType::Aggregate,
            (TypeExpr::Named(name), _) => {
                let base = parse_generic_inst_str(name).map(|(base, _)| base);
                if self.aggregates.contains(base.as_ref().unwrap_or(name)) {
                    CType::Aggregate
                } else {
                    CType::Word
                }
            }
            _ => CType::Word,
        }
    }
}

pub(crate) fn compact_type(name: &str) -> Option<(TypeExpr, CType)> {
    Some(match name {
        "u8" => (TypeExpr::U64, CType::U8),
        "u16" => (TypeExpr::U64, CType::U16),
        "u32" => (TypeExpr::U64, CType::U32),
        "i32" => (TypeExpr::I64, CType::I32),
        "f32" => (TypeExpr::F64, CType::F32),
        _ => return None,
    })
}
