//! Shared immutable input to direct and runtime-linked native emission.
use crate::ast::Module;
use crate::egraph::{optimize_module_for_direct, optimize_module_for_object, OptStats};
use std::time::Instant;

pub(crate) struct FastModule {
    pub(super) module: Module,
    pub(super) stats: OptStats,
    pub(super) started: Instant,
}

impl FastModule {
    fn prepare(source: &Module, optimize: fn(&mut Module) -> OptStats) -> Self {
        let started = Instant::now();
        let mut module = source.clone();
        crate::mono::specialize_module(&mut module);
        crate::stdlib::prune_unused_stdlib_fns(&mut module);
        let stats = optimize(&mut module);
        Self {
            module,
            stats,
            started,
        }
    }

    pub(crate) fn direct(source: &Module) -> Self {
        Self::prepare(source, optimize_module_for_direct)
    }

    pub(super) fn object(source: &Module) -> Self {
        Self::prepare(source, optimize_module_for_object)
    }

    pub(crate) fn into_object(self, source: &Module) -> Self {
        // Auto-memoization is the only difference between these two targets.
        // It precedes inlining, so clearing the flags afterwards is insufficient.
        if self.stats.auto_memoized_fns == 0 {
            return self;
        }
        let started = self.started;
        drop(self);
        Self {
            started,
            ..Self::object(source)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_reuses_the_prepared_tree_without_auto_memoization() {
        let module = crate::parser::parse_module(
            "module m
            fn main() -> u64 { let a = Vec.zeroed(3); a.len() }",
        )
        .unwrap();
        let direct = FastModule::direct(&module);
        let items = direct.module.items.as_ptr();
        let object = direct.into_object(&module);
        assert_eq!(items, object.module.items.as_ptr());
    }

    #[test]
    fn fallback_reoptimizes_tree_recursion_without_implicit_memo_tables() {
        let module = crate::parser::parse_module(
            "module m
            fn tree(n:u64) -> u64 {
                if n < 3 { return n; }
                tree(n / 2) ^ tree(n / 3)
            }
            fn main() -> u64 { let a = Vec.zeroed(3); tree(a.len()) }",
        )
        .unwrap();
        let direct = FastModule::direct(&module);
        assert_eq!(direct.stats.auto_memoized_fns, 1);
        let linked = direct.into_object(&module);
        assert_eq!(linked.stats.auto_memoized_fns, 0);
        assert!(linked
            .module
            .items
            .iter()
            .any(|item| matches!(item,crate::ast::Item::Fn(f) if f.name=="tree" && !f.memo)));
    }
}
