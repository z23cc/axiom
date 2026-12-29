//! Axiom v2.1 Data-Oriented SoA `Vec<MyStruct>` Lowering (`soa_vec.rs`):
//!   1. **Recursive Nested-Struct Flattening**: `struct Vec2 { x: f64, y: f64 }; struct Particle { id: u64, pos: Vec2, mass: f64 }`
//!      flattens into 4 cache-contiguous parallel column vectors:
//!      `__soa_ps_id: Vec`, `__soa_ps_pos__x: Vec<f64>`, `__soa_ps_pos__y: Vec<f64>`, `__soa_ps_mass: Vec<f64>`.
//!   2. **Zero-Materialization Scalar Replacement & Column Projection**:
//!      - `ps[i].pos.x` reads ONLY `__soa_ps_pos__x.get(i)` (never touches other columns!).
//!      - `for p in ps { acc += p.mass + p.pos.x; }` scalar-replaces field chains directly with
//!        `get_unchecked(__soa_i)` without ever materializing `Particle` or `Vec2` on the stack!
//!   3. **Cross-Function Zero-Copy Ownership Transfer**:
//!      - Parameters `ps: Vec<S>` / `mut ps: Vec<S>` / `take ps: Vec<S>` expand cleanly into
//!        $K$ column parameters preserving `ParamMode` (`Read` / `Mut` / `Take`)!
//!      - Returns `-> Vec<S>` synthesize a lightweight register-passed descriptor struct
//!        `struct __SoaVec_<S> { col0: Vec/Vec<f64>/Vec<str>, ... }` unpacked at every call site!
//!      - Runs BEFORE `drop_pass.rs`, so EVERY column — local, returned, or moved via `take` —
//!        is deterministically auto-dropped with ZERO leaks and ZERO double-frees!

use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet};

mod layout;
mod lower;
mod rewrite;

use layout::*;
use lower::*;
use rewrite::*;

/// Lowers `Vec<MyStruct>` (including nested structs, cross-function params, `take` moves,
/// and cross-function returns) into cache-contiguous SoA column vectors.
pub fn lower_soa_struct_vecs(m: &mut Module) -> usize {
    let mut all_structs: BTreeMap<String, StructDef> = BTreeMap::new();
    for it in &m.items {
        if let Item::Struct(s) = it {
            if s.type_params.is_empty() && !s.fields.is_empty() {
                all_structs.insert(s.name.clone(), s.clone());
            }
        }
    }

    let mut layouts: BTreeMap<String, SoaStructLayout> = BTreeMap::new();
    for (sname, sdef) in &all_structs {
        let mut cols = Vec::new();
        if flatten_struct_fields(sdef, &all_structs, &mut Vec::new(), &mut cols, 0)
            && !cols.is_empty()
        {
            layouts.insert(
                sname.clone(),
                SoaStructLayout {
                    struct_name: sname.clone(),
                    columns: cols,
                },
            );
        }
    }

    // Step 1: Collect cross-function `Vec<S>` parameter & return signatures.
    let mut param_layouts: BTreeMap<String, Vec<Option<(ParamMode, SoaStructLayout)>>> =
        BTreeMap::new();
    let mut ret_layouts: BTreeMap<String, SoaStructLayout> = BTreeMap::new();
    let mut needed_ret_structs: BTreeSet<String> = BTreeSet::new();

    for it in &m.items {
        if let Item::Fn(f) = it {
            if !f.type_params.is_empty() {
                continue;
            }
            let mut pl = Vec::with_capacity(f.params.len());
            let mut any_param_soa = false;
            for p in &f.params {
                if let Some(sname) = extract_vec_inner_struct(&p.ty, &layouts) {
                    pl.push(Some((p.mode, layouts[&sname].clone())));
                    any_param_soa = true;
                } else {
                    pl.push(None);
                }
            }
            if any_param_soa {
                param_layouts.insert(f.name.clone(), pl);
            }
            if let Some(sname) = extract_vec_inner_struct(&f.ret_ty, &layouts) {
                ret_layouts.insert(f.name.clone(), layouts[&sname].clone());
                needed_ret_structs.insert(sname);
            }
        }
    }

    let sigs = SoaSignatures {
        param_layouts,
        ret_layouts,
    };

    // Step 2: Synthesize `struct __SoaVec_<S>` descriptors for functions returning `Vec<S>`.
    let mut synth_structs = Vec::new();
    for sname in &needed_ret_structs {
        let layout = &layouts[sname];
        let span = all_structs[sname].span;
        let fields = layout
            .columns
            .iter()
            .map(|c| {
                let (_, vty) = col_vec_ctor_and_ty(&c.leaf_ty);
                FieldDef {
                    name: c.col_suffix.clone(),
                    ty: TypeExpr::Named(vty.to_string()),
                    is_priv: false,
                    span,
                }
            })
            .collect();
        synth_structs.push(Item::Struct(StructDef {
            name: soa_ret_struct_name(sname),
            type_params: Vec::new(),
            fields,
            origin_module: None,
            span,
        }));
    }

    let mut lowered_count = 0usize;
    let mut counter = 0usize;

    // Step 3: Transform every function signature and body.
    for it in &mut m.items {
        match it {
            Item::Fn(f) if f.type_params.is_empty() => {
                let mut soa_vars: BTreeMap<String, SoaStructLayout> = BTreeMap::new();
                // Expand `Vec<S>` parameters into $K$ column parameters preserving `ParamMode`!
                let mut new_params = Vec::with_capacity(f.params.len());
                for p in &f.params {
                    if let Some(sname) = extract_vec_inner_struct(&p.ty, &layouts) {
                        let layout = layouts[&sname].clone();
                        for col in &layout.columns {
                            let (_, vty) = col_vec_ctor_and_ty(&col.leaf_ty);
                            new_params.push(Param {
                                mode: p.mode,
                                name: col_var_name(&p.name, &col.col_suffix),
                                ty: TypeExpr::Named(vty.to_string()),
                                span: p.span,
                            });
                        }
                        soa_vars.insert(p.name.clone(), layout);
                        lowered_count += 1;
                    } else {
                        new_params.push(p.clone());
                    }
                }
                f.params = new_params;

                let cur_ret_soa = if let Some(sname) = extract_vec_inner_struct(&f.ret_ty, &layouts)
                {
                    f.ret_ty = TypeExpr::Named(soa_ret_struct_name(&sname));
                    Some(layouts[&sname].clone())
                } else {
                    None
                };

                lower_soa_block(
                    &mut f.body,
                    &all_structs,
                    &layouts,
                    &sigs,
                    cur_ret_soa.as_ref(),
                    true,
                    &mut soa_vars,
                    &mut counter,
                    &mut lowered_count,
                );
            }
            Item::Test(t) => {
                let mut soa_vars: BTreeMap<String, SoaStructLayout> = BTreeMap::new();
                lower_soa_block(
                    &mut t.body,
                    &all_structs,
                    &layouts,
                    &sigs,
                    None,
                    false,
                    &mut soa_vars,
                    &mut counter,
                    &mut lowered_count,
                );
            }
            Item::Impl(im) if im.type_params.is_empty() => {
                for mf in &mut im.methods {
                    let mut soa_vars: BTreeMap<String, SoaStructLayout> = BTreeMap::new();
                    lower_soa_block(
                        &mut mf.body,
                        &all_structs,
                        &layouts,
                        &sigs,
                        None,
                        false,
                        &mut soa_vars,
                        &mut counter,
                        &mut lowered_count,
                    );
                }
            }
            _ => {}
        }
    }

    if !synth_structs.is_empty() {
        synth_structs.extend(std::mem::take(&mut m.items));
        m.items = synth_structs;
    }

    lowered_count
}
