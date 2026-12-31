//! Keeps a `Vec<S>` of a struct `S` as one vector for each field ("struct of arrays"):
//!   1. A struct inside `S` gives a column for each of its fields. `Particle { id, pos: Vec2, mass }`
//!      has the columns `id`, `pos.x`, `pos.y` and `mass`.
//!   2. `ps[i].pos.x` and `for p in ps { s += p.mass; }` read only the columns they use.
//!   3. A parameter `ps: Vec<S>` becomes a parameter for each column, with the same `ParamMode`. A
//!      function that returns `Vec<S>` returns the struct `__SoaVec_S` that holds the columns.
//!   4. Columns that a function fills but never reads are not made at all.
//!
//! The interpreter defines what the program means, so the rewritten program evaluates the same
//! expressions in the same order and stops with the same faults. It runs before `drop_pass`, which
//! then drops the columns like any other vector.

use crate::ast::*;
use crate::verify::expr_ty::DeclaredTypes;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

mod dead_columns;
mod layout;
mod lower;
mod replaced;

use crate::opt::walk;
use layout::*;
pub(crate) use layout::{name_in_columns, vector_of_column};
use lower::*;
use replaced::ReplacedParams;

/// Returns how many vectors of structs the module handles.
pub fn lower_soa_struct_vecs(m: &mut Module) -> usize {
    normalize_constructors(m);
    let types = DeclaredTypes::of(m);
    // A resource needs its complete value at replacement and at final release.
    let resources: BTreeSet<_> = m
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Impl(im) if im.trait_name == "Drop" => Some(&im.target_ty),
            _ => None,
        })
        .collect();
    let mut structs = BTreeMap::new();
    for item in &m.items {
        if let Item::Struct(s) = item {
            if s.type_params.is_empty() && !resources.contains(&s.name) {
                structs.insert(s.name.clone(), s.clone());
            }
        }
    }
    let layout = |name: &String| Some((name.clone(), Rc::new(Layout::of(name, &structs, &types)?)));
    let mut program = Program {
        layouts: structs.keys().filter_map(layout).collect(),
        structs,
        types,
        fns: BTreeMap::new(),
        methods: BTreeMap::new(),
        replaced: ReplacedParams::of(m),
        aliased: BTreeSet::new(),
    };

    let mut packed = BTreeSet::new();
    for item in &m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                let replaced = |nth| program.replaced.by_fn(&f.name, nth);
                let sig = signature(f, &program, replaced);
                packed.extend(sig.returned.as_ref().map(|l| l.struct_name.clone()));
                program.fns.insert(f.name.clone(), sig);
            }
            Item::Impl(im) if im.type_params.is_empty() => {
                for f in &im.methods {
                    let replaced = |nth| program.replaced.by_method(&f.name, nth);
                    let sig = signature(f, &program, replaced);
                    packed.extend(sig.returned.as_ref().map(|l| l.struct_name.clone()));
                    let name = (im.target_ty.clone(), f.name.clone());
                    program.methods.insert(name, sig);
                }
            }
            _ => {}
        }
    }

    let original = m.items.clone();
    let (mut vectors, mut found) = lower(m, &program);
    if !found.aliased.is_empty() {
        // Rare, and known only now. The loops of a function have to copy what they read.
        m.items = original;
        program.aliased = found.aliased;
        (vectors, found) = lower(m, &program);
    }
    packed.extend(found.packed);
    let packed = packed.iter().map(|name| {
        let span = program.structs[name].span;
        Item::Struct(program.layouts[name].returned_def(span))
    });
    m.items.splice(0..0, packed);
    vectors
}

fn lower(m: &mut Module, program: &Program) -> (usize, Found) {
    let mut vectors = 0;
    let mut found = Found::default();
    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => {
                vectors += Lowering::new(program, &mut found).function(f, None);
            }
            Item::Impl(im) if im.type_params.is_empty() => {
                for f in &mut im.methods {
                    let lowering = Lowering::new(program, &mut found);
                    vectors += lowering.function(f, Some(&im.target_ty));
                }
            }
            Item::Test(t) => {
                vectors += Lowering::new(program, &mut found).test(&mut t.body);
            }
            _ => {}
        }
    }
    (vectors, found)
}

fn signature(f: &FnDef, program: &Program, replaced: impl Fn(usize) -> bool) -> Signature {
    let params = f.params.iter().filter(|p| p.name != "self");
    let param = |(nth, p): (usize, &Param)| SigParam {
        mode: p.mode,
        ty: p.ty.clone(),
        layout: program.vector_layout(&p.ty),
        replaced: replaced(nth),
    };
    Signature {
        params: params.enumerate().map(param).collect(),
        returned: program.vector_layout(&f.ret_ty),
    }
}

/// `Vec.new_f64()` for `Vec<f64>.new()`, and so on: the names that the later passes know.
fn normalize_constructors(m: &mut Module) {
    fn part(part: walk::Part<'_>) {
        match part {
            walk::Part::Expr(e) => expr(e),
            walk::Part::Block(b) => block(b),
        }
    }

    fn block(b: &mut Block) {
        for stmt in &mut b.stmts {
            walk::stmt_parts(stmt, &mut part);
        }
        if let Some(tail) = &mut b.tail {
            expr(tail);
        }
    }

    fn expr(e: &mut Expr) {
        if let Expr::MethodCall {
            receiver, method, ..
        } = e
        {
            if matches!(method.as_str(), "new" | "with_capacity")
                || (method == "zeroed" && matches!(receiver.as_str(), "Vec<u64>" | "Vec<u8>"))
            {
                let suffix = match receiver.as_str() {
                    "Vec<u64>" => Some(""),
                    "Vec<f64>" => Some("_f64"),
                    "Vec<str>" => Some("_str"),
                    "Vec<u8>" => Some("_u8"),
                    "Vec<f32>" => Some("_f32"),
                    _ => None,
                };
                if let Some(suffix) = suffix {
                    *receiver = "Vec".into();
                    method.push_str(suffix);
                }
            }
        }
        walk::expr_parts(e, &mut part);
    }

    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => block(&mut f.body),
            Item::Test(t) => block(&mut t.body),
            Item::Impl(im) if im.type_params.is_empty() => {
                im.methods.iter_mut().for_each(|f| block(&mut f.body))
            }
            _ => {}
        }
    }
}
