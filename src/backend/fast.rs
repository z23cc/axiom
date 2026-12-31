//! Shared immutable input to direct and runtime-linked native emission.
use crate::ast::{FnDef, Item, Module};
use crate::egraph::{OptStats, optimize_module_for_direct, optimize_module_for_object};
use crate::frontend::fn_key::Digest;
use crate::opt::ssa::SsaLowering;
use std::borrow::Cow;
use std::cell::OnceCell;
use std::time::Instant;

pub(crate) struct FastModule {
    pub(super) module: Module,
    pub(super) stats: OptStats,
    pub(super) started: Instant,
    keys: OnceCell<Vec<Digest>>,
}

impl FastModule {
    fn specialize(module: &mut Module) {
        crate::mono::specialize_native(module);
        crate::stdlib::prune_unused_stdlib_fns(module);
    }

    fn prepare(source: Cow<'_, Module>, optimize: fn(&mut Module) -> OptStats) -> Self {
        let started = Instant::now();
        let mut module = source.into_owned();
        Self::specialize(&mut module);
        Self::optimize(module, started, optimize)
    }

    fn optimize(
        mut module: Module,
        started: Instant,
        optimize: fn(&mut Module) -> OptStats,
    ) -> Self {
        let stats = optimize(&mut module);
        Self {
            module,
            stats,
            keys: OnceCell::new(),
            started,
        }
    }

    pub(crate) fn direct(source: &Module) -> Self {
        Self::for_native(Cow::Borrowed(source))
    }

    pub(super) fn for_native(source: Cow<'_, Module>) -> Self {
        Self::prepare(source, optimize_module_for_direct)
    }

    // Keep only the digests, in module order. Rebuilding for a different
    // memoization policy creates a fresh module and therefore fresh keys.
    pub(super) fn functions(&self) -> (SsaLowering<'_>, Vec<(&FnDef, &Digest)>) {
        let lowering = SsaLowering::new(&self.module);
        let keys = self.keys.get_or_init(|| {
            super::table::codegen_keys(&self.module, |name| lowering.is_pure(name))
                .into_iter()
                .map(|key| key.key)
                .collect()
        });
        let eligible = self
            .module
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .zip(keys)
            .filter(|(f, _)| f.type_params.is_empty())
            .collect();
        (lowering, eligible)
    }

    pub(super) fn object(source: &Module) -> Self {
        Self::prepare(Cow::Borrowed(source), optimize_module_for_object)
    }

    pub(crate) fn owned_object(source: Module) -> Self {
        Self::prepare(Cow::Owned(source), optimize_module_for_object)
    }

    pub(crate) fn build(mut module: Module) -> (Self, Option<Module>) {
        let started = Instant::now();
        Self::specialize(&mut module);
        // Only automatic memoization can force a second optimization policy.
        // Inspect specialized functions before inlining changes the call graph.
        let fallback = module
            .items
            .iter()
            .any(|it| matches!(it, Item::Fn(f) if crate::egraph::auto_memo_candidate(f)))
            .then(|| module.clone());
        (
            Self::optimize(module, started, optimize_module_for_direct),
            fallback,
        )
    }

    pub(crate) fn into_object(self, fallback: Option<Module>) -> Self {
        if self.stats.auto_memoized_fns == 0 {
            return self;
        }
        let started = self.started;
        drop(self);
        Self::optimize(
            fallback.expect("auto-memoized module needs a snapshot"),
            started,
            optimize_module_for_object,
        )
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
        let (direct, fallback) = FastModule::build(module);
        assert!(fallback.is_none());
        let items = direct.module.items.as_ptr();
        let key = direct.functions().1[0].1 as *const Digest;
        let object = direct.into_object(fallback);
        assert_eq!(items, object.module.items.as_ptr());
        assert_eq!(key, object.functions().1[0].1 as *const Digest);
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
        let (direct, fallback) = FastModule::build(module);
        assert_eq!(direct.stats.auto_memoized_fns, 1);
        assert_eq!(direct.functions().1.len(), 2);
        let linked = direct.into_object(fallback);
        assert!(linked.keys.get().is_none());
        assert_eq!(linked.stats.auto_memoized_fns, 0);
        assert!(
            linked
                .module
                .items
                .iter()
                .any(|item| matches!(item,crate::ast::Item::Fn(f) if f.name=="tree" && !f.memo))
        );
    }
}
