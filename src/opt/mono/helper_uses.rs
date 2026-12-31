//! A helper executes a piece of its enclosing function, which can have other effects elsewhere.
use super::*;
use crate::opt::generic_fns::{lookup, Env, TypedWalk};
use crate::verify::{builtins, expr_ty::DeclaredTypes};

/// Collect after substitution so calls to a handler arm or callback have concrete targets.
/// Do this before comptime memoization and arena promotion consult the signatures.
pub(in crate::opt) fn infer(m: &mut Module, generated: impl Fn(&FnDef) -> bool) {
    if !m
        .items
        .iter()
        .any(|item| matches!(item, Item::Fn(f) if generated(f)))
    {
        return;
    }
    let types = DeclaredTypes::of(m);
    let mut tables = BTreeSet::new();
    let mut uses = BTreeMap::new();
    for item in &m.items {
        match item {
            Item::Fn(f) => {
                uses.insert(
                    f.name.clone(),
                    f.uses.iter().cloned().collect::<BTreeSet<_>>(),
                );
            }
            Item::Table(t) => {
                tables.insert(t.name.clone());
            }
            _ => {}
        }
    }

    let mut callers: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut helpers = Vec::new();
    for item in &mut m.items {
        let Item::Fn(f) = item else { continue };
        if !generated(f) {
            continue;
        }
        let mut scan = Scan {
            types: &types,
            tables: &tables,
            uses: uses.get_mut(&f.name).unwrap(),
            calls: BTreeSet::new(),
        };
        let mut env = f
            .params
            .iter()
            .map(|p| (p.name.clone(), Some(p.ty.clone())))
            .collect();
        for param in f.params.iter().filter(|p| p.mode == ParamMode::Take) {
            scan.drops(Some(&param.ty));
        }
        scan.rewrite_block(&mut f.body, &mut env);
        for callee in scan.calls {
            callers.entry(callee).or_default().push(&f.name);
        }
        helpers.push((&f.name, &mut f.uses));
    }
    // A callback can itself call a helper generated later in the same pass.
    let mut pending: Vec<_> = callers.keys().map(String::as_str).collect();
    while let Some(callee) = pending.pop() {
        let Some(effects) = uses.get(callee).cloned() else {
            continue;
        };
        for &caller in &callers[callee] {
            let target = uses.get_mut(caller).unwrap();
            let before = target.len();
            target.extend(effects.iter().cloned());
            if target.len() > before && callers.contains_key(caller) {
                pending.push(caller);
            }
        }
    }
    for (name, signature) in helpers {
        *signature = uses[name].iter().cloned().collect();
    }
}

struct Scan<'a> {
    types: &'a DeclaredTypes,
    tables: &'a BTreeSet<String>,
    uses: &'a mut BTreeSet<String>,
    calls: BTreeSet<String>,
}

impl Scan<'_> {
    fn method(&mut self, owner: &str, method: &str, module: bool) {
        if let Some(op) = builtins::lookup(owner, method, module) {
            if !op.effect.is_empty() {
                self.uses.insert(op.effect.into());
            }
        }
    }

    fn drops(&mut self, ty: Option<&TypeExpr>) {
        if let Some(ty) = ty {
            self.uses.extend(self.types.drop_effects(ty));
        }
    }

    fn instance(&mut self, ty: &TypeExpr, method: &str) {
        if let TypeExpr::Named(owner) = self.types.resolve(ty) {
            self.method(owner, method, false);
            // `set`, `remove` and `clear` drop values of the map.
            if builtins::lookup(owner, method, false).is_some_and(|op| op.mutates) {
                self.drops(Some(ty));
            }
        }
    }
}

impl TypedWalk for Scan<'_> {
    fn types(&self) -> &DeclaredTypes {
        self.types
    }

    fn on_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Parallel { .. } | Stmt::Spawn { .. } | Stmt::ParFor { .. } => {
                self.uses.insert("Task".into());
            }
            Stmt::Assign {
                target: LValue::TableField { table, .. },
                ..
            } => {
                self.uses.insert(table.clone());
            }
            _ => {}
        }
    }

    fn on_let(&mut self, ty: Option<&TypeExpr>) {
        self.drops(ty);
    }

    fn rewrite_expr(&mut self, expr: &mut Expr, env: &Env) {
        self.walk_expr(expr, env);
        if self.types.has_drop_effects()
            && matches!(
                expr,
                Expr::Call { .. }
                    | Expr::MethodCall { .. }
                    | Expr::MethodCallExpr { .. }
                    | Expr::StructLit { .. }
                    | Expr::VariantLit { .. }
            )
        {
            // Not each of these values is dropped here. An effect too many only keeps the helper
            // from being taken for a pure function.
            let ty = self.types.expr_ty(expr, &lookup(env));
            self.drops(ty.as_ref());
        }
        match expr {
            Expr::Call { callee, .. } => {
                if let Some(ef) = self.types.extern_fn(callee) {
                    if let (true, Some(uses)) = (ef.trusted_stdlib, &ef.uses) {
                        self.uses.extend(uses.iter().cloned());
                    } else {
                        self.uses.insert("Ffi".into());
                    }
                } else {
                    self.calls.insert(callee.clone());
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                if self.tables.contains(receiver) {
                    self.uses.insert(receiver.clone());
                } else if receiver == "Task" && matches!(method.as_str(), "spawn" | "spawn_inline")
                {
                    // Nested spawns pass the outlined worker as a function address.
                    self.uses.insert("Task".into());
                    if let Some(Expr::Var(name, _)) = args.first().map(|a| &a.expr) {
                        self.calls.insert(name.clone());
                    }
                } else if let Some(ty) = env.get(receiver) {
                    if let Some(ty) = ty {
                        self.instance(ty, method);
                    }
                } else {
                    self.method(receiver, method, true);
                }
            }
            Expr::MethodCallExpr {
                receiver, method, ..
            } => {
                if let Some(ty) = self.types.expr_ty(receiver, &lookup(env)) {
                    self.instance(&ty, method);
                }
            }
            Expr::TableIndex { table, .. } if self.tables.contains(table) => {
                self.uses.insert(table.clone());
            }
            Expr::TierRpc {
                tier: Tier::Server, ..
            } => {
                self.uses.insert("Net".into());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `uses` of the functions that the compiler makes of `source`, by name.
    fn helpers(source: &str) -> BTreeMap<String, Vec<String>> {
        let mut m = crate::parser::parse_module(source).unwrap();
        specialize_module(&mut m);
        let fns = m.items.into_iter().filter_map(|item| match item {
            Item::Fn(f) => Some((f.name, f.uses)),
            _ => None,
        });
        fns.filter(|(name, _)| name.contains('$') || name.starts_with("__ax_spawn"))
            .collect()
    }

    fn uses_of<'h>(helpers: &'h BTreeMap<String, Vec<String>>, start: &str) -> &'h [String] {
        let mut found = helpers.iter().filter(|(name, _)| name.starts_with(start));
        found
            .next()
            .unwrap_or_else(|| panic!("{start}: {helpers:?}"))
            .1
    }

    #[test]
    fn helpers_use_only_the_effects_of_their_bodies_and_callees() {
        let made = helpers(
            "module helpers
             effect E { fn read(x: u64) -> u64; }
             struct S { n: u64 }
             impl S { fn get(self) -> u64 uses { E } { E.read(self.n) } }
             fn sample(x: u64) -> u64 uses { E } { let s = new S { n: x }; s.get() }
             fn read_clock() -> u64 uses { Clock } {
                 handle sample(1) with E {
                     read(x) => if x > 5 { return x; } else { Clock.now() + x }
                 }
             }
             fn run(c: Channel) uses { Clock, Task, Console } {
                 Console.print(1);
                 spawn { arena { c.send(read_clock()); } }
             }",
        );
        assert_eq!(uses_of(&made, "$closure_"), ["Clock"]);
        assert_eq!(uses_of(&made, "S__get$copy_"), ["Clock"]);
        assert_eq!(uses_of(&made, "sample$copy_"), ["Clock"]);
        assert_eq!(uses_of(&made, "__ax_spawn_worker_"), ["Clock", "Task"]);
    }

    #[test]
    fn a_copy_has_the_effects_of_its_callback() {
        let made = helpers(
            "module helpers
             fn run(f: fn(u64) -> u64) -> u64 { f(1) }
             fn main() -> u64 uses { Mem } { run(|x| Mem.live_allocs() + x) }",
        );
        assert_eq!(uses_of(&made, "run$copy_"), ["Mem"]);
    }
}
