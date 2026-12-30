//! Compile-time Zero-Cost Specialization Pass:
//!   1. Static Monomorphization of Algebraic Effect Handlers (`handle expr with Eff { ... }`)
//!      — eliminates 100% of runtime handler dispatch overhead (`0 ns` vs Blood's runtime stack!).
//!   2. Static Monomorphization of Generic Functions (`fn name<T>(...)`)
//!      — stamps out concrete type-specialized functions with zero boxing or vtables.

use crate::ast::*;
use crate::opt::generic_fns::{monomorphize_generic_fns, OnUnknownType};
use crate::opt::generic_types::{map_module_types, Aliases, Rewrite};
use std::collections::{BTreeMap, BTreeSet};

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
    pub bounds_checks_elided: usize,
    pub vector_fills_presized: usize,
    pub auto_drops_inserted: usize,
    pub ownership_moves_tracked: usize,
    pub auto_arenas_promoted: usize,
    pub channel_structs_lowered: usize,
    pub spawns_outlined: usize,
}

pub fn specialize_module(m: &mut Module) -> MonoStats {
    crate::stdlib::link_referenced_stdlib(m);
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
    lower_ergonomics_and_bounds(m, &mut stats);
    monomorphize_traits_and_impls(m, &mut stats);
    specialize_effects(m, &mut stats);
    defunctionalize_vec_closures(m, &mut stats);
    eval_comptime_exprs(m, &mut stats);
    stats.channel_structs_lowered = crate::opt::concurrent::lower_channel_structs(m);
    let (drops, moves) = crate::opt::drop_pass::insert_deterministic_drops(m);
    stats.auto_drops_inserted = drops;
    stats.ownership_moves_tracked = moves;
    stats.auto_arenas_promoted = crate::opt::auto_arena::promote_non_escaping_arenas(m);
    stats.spawns_outlined = crate::opt::concurrent::outline_spawns(m);
    stats
}

// ============================================================================

mod closures;
mod comptime;
mod effects;
mod ergonomics;
mod pipelines;
mod traits;

use closures::defunctionalize_vec_closures;
pub(crate) use closures::{mark_merged_stages, merged_stage, CLOSURE_HELPER};
use comptime::{eval_comptime_exprs, lower_refinement_types};
use effects::specialize_effects;
use ergonomics::lower_ergonomics_and_bounds;
pub(crate) use ergonomics::lower_tries_and_ranges;
use traits::monomorphize_traits_and_impls;
