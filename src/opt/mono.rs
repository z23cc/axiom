//! Compile-time Zero-Cost Specialization Pass:
//!   1. Static Monomorphization of Algebraic Effect Handlers (`handle expr with Eff { ... }`)
//!      — eliminates 100% of runtime handler dispatch overhead (`0 ns` vs Blood's runtime stack!).
//!   2. Static Monomorphization of Generic Functions (`fn name<T>(...)`)
//!      — stamps out concrete type-specialized functions with zero boxing or vtables.

use crate::ast::*;
use crate::frontend::namespaces::method_symbol;
use crate::opt::generic_fns::{monomorphize_generic_fns, OnUnknownType};
use crate::opt::generic_types::{map_module_types, Aliases};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Debug, Clone, Default)]
pub struct MonoStats {
    pub effect_handlers_inlined: usize,
    pub generic_instances_created: usize,
    pub generic_types_monomorphized: usize,
    pub soa_vecs_lowered: usize,
    pub closures_inlined: usize,
    pub iterator_chains_fused: usize,
    pub refinement_types_lowered: usize,
    pub comptime_exprs_folded: usize,
    pub trait_methods_monomorphized: usize,
    pub vector_fills_presized: usize,
    pub auto_drops_inserted: usize,
    pub ownership_moves_tracked: usize,
    pub auto_arenas_promoted: usize,
    pub spawns_outlined: usize,
}

pub fn specialize_module(m: &mut Module) -> MonoStats {
    specialize(m, false)
}

pub(crate) fn specialize_native(m: &mut Module) -> MonoStats {
    specialize(m, true)
}

fn specialize(m: &mut Module, native: bool) -> MonoStats {
    crate::stdlib::link_referenced_stdlib(m);
    crate::opt::contracts::check_at_entry(m);
    crate::opt::c_abi::resolve_c_signatures(m);
    crate::opt::reduction::name_terms(m);
    // Even scalar functions need the drop pass for alpha renaming and
    // short-circuit lowering. Only skip passes with no applicable constructs.
    let scalar = is_scalar_module(m);
    if !scalar {
        crate::opt::struct_eq::lower_assert_eq(m);
    }
    crate::opt::unique_names::give_unique_names(m);
    let mut stats = if scalar {
        MonoStats::default()
    } else {
        lower_high_level_constructs(m)
    };
    crate::opt::struct_eq::lower_struct_eq(m);
    if native && !scalar {
        crate::opt::unions::tag_unions(m);
    }
    let (drops, moves) = crate::opt::drop_pass::insert_deterministic_drops(m);
    stats.auto_drops_inserted = drops;
    stats.ownership_moves_tracked = moves;
    if !scalar {
        stats.auto_arenas_promoted = crate::opt::auto_arena::promote_non_escaping_arenas(m);
        stats.spawns_outlined = crate::opt::concurrent::outline_spawns(m);
    }
    stats
}

fn lower_high_level_constructs(m: &mut Module) -> MonoStats {
    // 1. Monomorphize generic functions FIRST (handles `fn unwrap_or<T>(o: Option<T>)` & `fn f<T: Trait>(x: T)`)
    let mut stats = MonoStats {
        generic_instances_created: monomorphize_generic_fns(m, OnUnknownType::KeepCall).instances,
        ..MonoStats::default()
    };
    // 2. Monomorphize generic ADTs (`Pair<A,B>`, `Option<T>`, `Result<T,E>`) & generic `impl<T>` blocks!
    stats.generic_types_monomorphized = crate::opt::generic_types::monomorphize_generic_types(m);
    crate::opt::generic_types::erase_labels(m);
    // 3. Lower SoA `Vec<MyStruct>` (including nested structs, cross-fn params/returns, and concrete generic structs!)
    stats.soa_vecs_lowered = crate::opt::soa_vec::lower_soa_struct_vecs(m);
    lower_refinement_types(m, &mut stats);
    crate::opt::unions::join_states(m);
    // 4. The passes from here on see no closures, callbacks and effects.
    let written = fn_names(m);
    lower_closures(m, &mut stats);
    lower_ergonomics_and_bounds(m, &mut stats);
    monomorphize_traits_and_impls(m, &mut stats);
    helper_uses::infer(m, |f| !written.contains(&f.name));
    eval_comptime_exprs(m, &mut stats);
    stats
}

/// The names of the functions, and those that the methods have as functions.
fn fn_names(m: &Module) -> HashSet<String> {
    let mut names = HashSet::new();
    for item in &m.items {
        match item {
            Item::Fn(f) => {
                names.insert(f.name.clone());
            }
            Item::Impl(im) => {
                let methods = im.methods.iter();
                names.extend(methods.map(|f| method_symbol(&im.target_ty, &f.name)));
            }
            _ => {}
        }
    }
    names
}

// This is a closed subset. Unknown syntax, indirect calls and function
// values always use the general lowering path for the entire module.
fn is_scalar_module(m: &Module) -> bool {
    fn scalar(ty: &TypeExpr) -> bool {
        matches!(
            ty,
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Unit
        )
    }

    fn block(b: &Block, names: &HashSet<&str>) -> bool {
        b.stmts.iter().all(|s| match s {
            Stmt::Let { ty, value, .. } => ty.as_ref().is_none_or(scalar) && expr(value, names),
            Stmt::Assign {
                target: LValue::Var(..),
                value,
                ..
            }
            | Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::ExprStmt { expr: value, .. } => expr(value, names),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                expr(cond, names)
                    && block(then_blk, names)
                    && else_blk.as_ref().is_none_or(|b| block(b, names))
            }
            _ => false,
        }) && b.tail.as_deref().is_none_or(|e| expr(e, names))
    }

    fn expr(e: &Expr, names: &HashSet<&str>) -> bool {
        match e {
            Expr::IntLit(..) | Expr::FloatLit(..) | Expr::BoolLit(..) | Expr::UnitLit(..) => true,
            Expr::Var(name, _) => !names.contains(name.as_str()),
            Expr::Unary { expr: arg, .. } => expr(arg, names),
            Expr::Binary { lhs, rhs, .. } => expr(lhs, names) && expr(rhs, names),
            Expr::Call { callee, args, .. } => {
                names.contains(callee.as_str())
                    && args
                        .iter()
                        .all(|a| a.mode == ParamMode::Read && expr(&a.expr, names))
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => expr(cond, names) && block(then_blk, names) && block(else_blk, names),
            Expr::Match {
                scrutinee, arms, ..
            } => {
                expr(scrutinee, names)
                    && arms.iter().all(|arm| {
                        matches!(
                            arm.pattern,
                            Pattern::Wildcard | Pattern::Int(_) | Pattern::Bool(_)
                        ) && arm.guard.is_none()
                            && expr(&arm.body, names)
                    })
            }
            _ => false,
        }
    }

    let mut names = HashSet::new();
    for item in &m.items {
        let Item::Fn(f) = item else { return false };
        if f.tier != Tier::Shared
            || f.reactive
            || !f.type_params.is_empty()
            || !f.uses.is_empty()
            || !f.fails.is_empty()
            || !f.requires.is_empty()
            || !f.ensures.is_empty()
            || f.decreases.is_some()
            || !scalar(&f.ret_ty)
            || !f
                .params
                .iter()
                .all(|p| p.mode == ParamMode::Read && scalar(&p.ty))
        {
            return false;
        }
        names.insert(f.name.as_str());
    }
    m.items
        .iter()
        .all(|item| matches!(item, Item::Fn(f) if block(&f.body, &names)))
}

// ============================================================================

mod captures;
mod closures;
mod comptime;
mod ergonomics;
pub(super) mod helper_uses;
mod loop_vectors;
mod pipelines;
mod traits;

pub(crate) use closures::{lower_closures, REFUSED_CALL};
use comptime::{eval_comptime_exprs, lower_refinement_types};
use ergonomics::lower_ergonomics_and_bounds;
pub(crate) use ergonomics::lower_tries_and_ranges;
use traits::monomorphize_traits_and_impls;
