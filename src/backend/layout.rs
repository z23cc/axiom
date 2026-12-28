//! Shared recursive native word layout for ARM64 and x86_64 Full-SSA backends.
//!
//! Single source of truth for word widths and field offsets of structs, nested structs,
//! empty structs, enums/typestates (including multi-word payloads), and typestate unions.

use crate::ast::*;
use crate::opt::ssa::SsaType;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) type FieldLayout = (String, TypeExpr, usize, usize);
pub(crate) type EnumVariantLayout = (String, Vec<FieldLayout>);

#[derive(Debug, Clone)]
pub(crate) struct NativeTypeLayout {
    pub struct_widths: BTreeMap<String, usize>,
    /// Per struct: `(field_name, field_ty, word_offset, word_width)` in declaration order.
    pub struct_field_layouts: BTreeMap<String, Vec<FieldLayout>>,
    /// Per typestate/enum: total word width (`1` if unit-only, else `1 + max_payload_words`).
    pub enum_widths: BTreeMap<String, usize>,
    /// Per typestate/enum: ordered variants `(variant_name, [(field_name, field_ty, word_off, word_w)])`.
    pub enum_variant_layouts: BTreeMap<String, Vec<EnumVariantLayout>>,
    /// Per `(typestate, variant_idx)`: payload word width (`0` for unit variant).
    pub variant_payload_widths: BTreeMap<(String, usize), usize>,
}

impl NativeTypeLayout {
    pub(crate) fn from_module(m: &Module, backend_name: &str) -> Result<Self, String> {
        Self::build(m, Some(backend_name))
    }

    pub(crate) fn from_module_unbounded(m: &Module) -> Result<Self, String> {
        Self::build(m, None)
    }

    fn build(m: &Module, max_one_field_backend: Option<&str>) -> Result<Self, String> {
        let mut raw_structs: BTreeMap<String, &StructDef> = BTreeMap::new();
        let mut raw_enums: BTreeMap<String, &TypestateDef> = BTreeMap::new();
        for item in &m.items {
            match item {
                Item::Struct(sd) => {
                    raw_structs.insert(sd.name.clone(), sd);
                }
                Item::Typestate(ts) => {
                    if let Some(backend_name) = max_one_field_backend {
                        for v in &ts.variants {
                            if v.fields.len() > 1 {
                                return Err(format!(
                                    "`{backend_name}` supports up to 1 payload field per enum variant (`{}::{}` has {}) — use default `axiom build`",
                                    ts.name,
                                    v.name,
                                    v.fields.len()
                                ));
                            }
                        }
                    }
                    raw_enums.insert(ts.name.clone(), ts);
                }
                _ => {}
            }
        }

        let mut layout = Self {
            struct_widths: BTreeMap::new(),
            struct_field_layouts: BTreeMap::new(),
            enum_widths: BTreeMap::new(),
            enum_variant_layouts: BTreeMap::new(),
            variant_payload_widths: BTreeMap::new(),
        };

        let mut visiting = BTreeSet::new();
        for name in raw_enums.keys() {
            layout.compute_enum(name, &raw_structs, &raw_enums, &mut visiting)?;
        }
        for name in raw_structs.keys() {
            layout.compute_struct(name, &raw_structs, &raw_enums, &mut visiting)?;
        }
        Ok(layout)
    }

    fn compute_ty_width(
        &mut self,
        ty: &TypeExpr,
        raw_structs: &BTreeMap<String, &StructDef>,
        raw_enums: &BTreeMap<String, &TypestateDef>,
        visiting: &mut BTreeSet<String>,
    ) -> Result<usize, String> {
        match ty {
            TypeExpr::Unit => Ok(0),
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.compute_ty_width(inner, raw_structs, raw_enums, visiting)
            }
            TypeExpr::Named(n) => {
                if raw_structs.contains_key(n) {
                    self.compute_struct(n, raw_structs, raw_enums, visiting)
                } else if raw_enums.contains_key(n) {
                    self.compute_enum(n, raw_structs, raw_enums, visiting)
                } else {
                    Ok(1)
                }
            }
            TypeExpr::Typestate(en, _) => {
                if raw_enums.contains_key(en) {
                    self.compute_enum(en, raw_structs, raw_enums, visiting)
                } else {
                    Ok(1)
                }
            }
            TypeExpr::Union(alts) => {
                let mut max_w = 1usize;
                for alt in alts {
                    let w = self.compute_ty_width(alt, raw_structs, raw_enums, visiting)?;
                    if w > max_w {
                        max_w = w;
                    }
                }
                Ok(max_w)
            }
            _ => Ok(1),
        }
    }

    fn compute_struct(
        &mut self,
        name: &str,
        raw_structs: &BTreeMap<String, &StructDef>,
        raw_enums: &BTreeMap<String, &TypestateDef>,
        visiting: &mut BTreeSet<String>,
    ) -> Result<usize, String> {
        if let Some(&w) = self.struct_widths.get(name) {
            return Ok(w);
        }
        let key = format!("S:{name}");
        if !visiting.insert(key.clone()) {
            return Err(format!("recursive struct `{name}` has infinite size"));
        }
        let sd = raw_structs[name];
        let mut fields = Vec::with_capacity(sd.fields.len());
        let mut off = 0usize;
        for fd in &sd.fields {
            let w = self.compute_ty_width(&fd.ty, raw_structs, raw_enums, visiting)?;
            fields.push((fd.name.clone(), fd.ty.clone(), off, w));
            off += w;
        }
        visiting.remove(&key);
        self.struct_field_layouts.insert(name.to_string(), fields);
        self.struct_widths.insert(name.to_string(), off);
        Ok(off)
    }

    fn compute_enum(
        &mut self,
        name: &str,
        raw_structs: &BTreeMap<String, &StructDef>,
        raw_enums: &BTreeMap<String, &TypestateDef>,
        visiting: &mut BTreeSet<String>,
    ) -> Result<usize, String> {
        if let Some(&w) = self.enum_widths.get(name) {
            return Ok(w);
        }
        let key = format!("E:{name}");
        if !visiting.insert(key.clone()) {
            return Err(format!("recursive enum `{name}` has infinite size"));
        }
        let ts = raw_enums[name];
        let mut max_payload_w = 0usize;
        let mut variants_meta = Vec::with_capacity(ts.variants.len());
        for (vidx, v) in ts.variants.iter().enumerate() {
            let mut pw = 0usize;
            let mut fmeta = Vec::with_capacity(v.fields.len());
            for pf in &v.fields {
                let fw = self.compute_ty_width(&pf.ty, raw_structs, raw_enums, visiting)?;
                fmeta.push((pf.name.clone(), pf.ty.clone(), pw, fw));
                pw += fw;
            }
            variants_meta.push((v.name.clone(), fmeta));
            self.variant_payload_widths
                .insert((name.to_string(), vidx), pw);
            if pw > max_payload_w {
                max_payload_w = pw;
            }
        }
        visiting.remove(&key);
        let total = 1 + max_payload_w;
        self.enum_variant_layouts
            .insert(name.to_string(), variants_meta);
        self.enum_widths.insert(name.to_string(), total);
        Ok(total)
    }

    pub(crate) fn type_expr_word_width(&self, ty: &TypeExpr) -> usize {
        match ty {
            TypeExpr::Unit => 0,
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => {
                self.type_expr_word_width(inner)
            }
            TypeExpr::Named(n) => {
                if let Some(&w) = self.struct_widths.get(n) {
                    w
                } else if let Some(&w) = self.enum_widths.get(n) {
                    w
                } else {
                    1
                }
            }
            TypeExpr::Typestate(en, _) => self.enum_widths.get(en).copied().unwrap_or(1),
            TypeExpr::Union(alts) => alts
                .iter()
                .map(|a| self.type_expr_word_width(a))
                .max()
                .unwrap_or(1),
            _ => 1,
        }
    }

    pub(crate) fn typestate_payload_words(&self, name: &str) -> usize {
        self.enum_widths
            .get(name)
            .copied()
            .unwrap_or(1)
            .saturating_sub(1)
    }

    pub(crate) fn ssa_type_word_width(&self, ty: &SsaType) -> usize {
        match ty {
            SsaType::Unit => 0,
            SsaType::Agg(te) => self.type_expr_word_width(te),
            _ => 1,
        }
    }

    pub(crate) fn encode_cache_fingerprint(&self, out: &mut String) {
        for (sn, flds) in &self.struct_field_layouts {
            out.push_str("S:");
            out.push_str(sn);
            out.push('{');
            for (fnm, fty, off, w) in flds {
                out.push_str(fnm);
                out.push(':');
                out.push_str(&fty.display());
                out.push('@');
                out.push_str(&off.to_string());
                out.push('+');
                out.push_str(&w.to_string());
                out.push(',');
            }
            out.push('}');
        }
        for (en, w) in &self.enum_widths {
            out.push_str("E:");
            out.push_str(en);
            out.push('=');
            out.push_str(&w.to_string());
            out.push('{');
            if let Some(variants) = self.enum_variant_layouts.get(en) {
                for (tag, (vname, fields)) in variants.iter().enumerate() {
                    out.push_str(&tag.to_string());
                    out.push(':');
                    out.push_str(vname);
                    out.push('(');
                    for (fnm, fty, off, fw) in fields {
                        out.push_str(fnm);
                        out.push(':');
                        out.push_str(&fty.display());
                        out.push('@');
                        out.push_str(&off.to_string());
                        out.push('+');
                        out.push_str(&fw.to_string());
                        out.push(',');
                    }
                    out.push_str(");");
                }
            }
            out.push_str("};");
        }
    }
}
