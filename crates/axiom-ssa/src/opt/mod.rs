//! True SSA IR and SSA-wired optimization entrypoints.

#[allow(unused_imports)]
pub(crate) use axiom_core::opt::{
    auto_arena, c_abi, concurrent, contracts, drop_pass, fill_trips, generic_fns, generic_growth,
    generic_types, mono, operands, reduction, scoped, shorthand, soa_vec, struct_eq, unions,
    unique_names, walk,
};

pub mod ssa;

pub mod egraph {
    pub use axiom_core::opt::egraph::*;

    fn run_ssa_phase(m: &mut crate::ast::Module, ast_roundtrip: bool, stats: &mut OptStats) {
        if ast_roundtrip {
            let ssa_stats = crate::opt::ssa::optimize_module_ssa(m);
            stats.ssa_fns_inlined = ssa_stats.fns_inlined;
            stats.ssa_functions_lowered = ssa_stats.functions_lowered;
            stats.ssa_phis_inserted = ssa_stats.phis_inserted;
            stats.ssa_constants_folded = ssa_stats.constants_folded;
            stats.ssa_branches_pruned = ssa_stats.branches_pruned;
            stats.ssa_gvn_eliminated = ssa_stats.gvn_eliminated;
            stats.ssa_licm_hoisted += ssa_stats.licm_hoisted;
            stats.ssa_bounds_elided = ssa_stats.bounds_elided;
            stats.ssa_dce_removed = ssa_stats.dce_removed;
            stats.copies_propagated += ssa_stats.constants_folded + ssa_stats.gvn_eliminated;
            stats.dead_lets_eliminated += ssa_stats.dce_removed;
        } else {
            stats.ssa_fns_inlined = crate::opt::ssa::inline_small_pure_fns_for_codegen(m);
        }
    }

    pub fn record_ssa_fn_stats(stats: &mut OptStats, ssa: &crate::opt::ssa::SsaFn) {
        stats.record_ssa_counts(
            ssa.stats.phis_inserted,
            ssa.stats.constants_folded,
            ssa.stats.branches_pruned,
            ssa.stats.gvn_eliminated,
            ssa.stats.licm_hoisted,
            ssa.stats.bounds_elided,
            ssa.stats.dce_removed,
        );
    }

    pub fn optimize_module(m: &mut crate::ast::Module) -> OptStats {
        optimize_module_with_ssa(
            m,
            Target {
                gpu_kernels: true,
                auto_memo: true,
                ast_roundtrip: true,
            },
            run_ssa_phase,
        )
    }

    pub fn optimize_module_for_codegen(m: &mut crate::ast::Module) -> OptStats {
        optimize_module_with_ssa(
            m,
            Target {
                gpu_kernels: true,
                auto_memo: true,
                ast_roundtrip: false,
            },
            run_ssa_phase,
        )
    }

    pub fn optimize_module_for_direct(m: &mut crate::ast::Module) -> OptStats {
        optimize_module_with_ssa(
            m,
            Target {
                gpu_kernels: false,
                auto_memo: true,
                ast_roundtrip: false,
            },
            run_ssa_phase,
        )
    }

    pub fn optimize_module_for_object(m: &mut crate::ast::Module) -> OptStats {
        optimize_module_with_ssa(
            m,
            Target {
                gpu_kernels: false,
                auto_memo: false,
                ast_roundtrip: false,
            },
            run_ssa_phase,
        )
    }
}
