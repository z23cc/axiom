//! A contract only observes the program. An engine leaves out a clause that is proven and can run
//! another one again, so the program has to do the same with it and without it.
use super::*;

/// The operations of a table that leave it as it is.
fn reads_table(method: &str) -> bool {
    builtins::lookup(builtins::TABLE, method, false).is_some_and(|op| !op.mutates)
}

impl Checker<'_> {
    /// The type of `clause`, a part of a contract of `f` that sees the variables of `env`.
    pub(super) fn check_contract(
        &mut self,
        clause: &Expr,
        f: &FnDef,
        active_tier: Tier,
        env: &BTreeMap<String, VarInfo>,
        expected: &TypeExpr,
    ) -> TypeExpr {
        self.check_observer(clause, f, active_tier, env, Some(expected))
    }

    /// The type of `clause`, which runs in a contract and only borrows the variables of `env`.
    pub(super) fn check_observer(
        &mut self,
        clause: &Expr,
        f: &FnDef,
        active_tier: Tier,
        env: &BTreeMap<String, VarInfo>,
        expected: Option<&TypeExpr>,
    ) -> TypeExpr {
        let mut env = self.captured_env(env);
        for info in env.values_mut() {
            info.mutable = false;
        }
        let moves = self.moves.clone();
        // A handler outside of the contract would run its operations in the program.
        let handled = std::mem::take(&mut self.handled_effects);
        // A loop in a contract has a contract of its own.
        let outer = std::mem::replace(&mut self.in_contract, true);
        let from = std::mem::replace(&mut self.contract_from, self.next_binding_id);
        let before = self.diagnostics.len();
        let ty = self.in_body(Body::Expression("a contract"), |checker| {
            checker.check_expr(clause, f, active_tier, &mut env, expected, true)
        });
        self.contract_from = from;
        self.in_contract = outer;
        self.handled_effects = handled;
        self.moves = moves;
        for d in &mut self.diagnostics[before..] {
            if matches!(
                d.code.as_str(),
                "IMMUTABLE_MUTATION"
                    | "MVS_IMMUTABLE_WRITE"
                    | "MVS_IMMUTABLE_BORROW_AS_MUT"
                    | "MVS_MOVE_FROM_BORROW"
            ) {
                // The variable can be `mut` in the program: to declare it so would not help.
                d.code = "CONTRACT_EFFECT".into();
                d.message = format!("a contract may only observe the program: {}", d.message);
                d.suggestions = vec![
                    "change it in the body of the function, or use a `let mut` of the contract"
                        .into(),
                ];
                d.auto_patches.clear();
            }
        }
        ty
    }

    /// Refuses, in a contract only, that it does `what`.
    pub(super) fn contract_effect(&mut self, what: &str, f: &FnDef, span: Span) {
        if self.in_contract {
            self.error(
                "CONTRACT_EFFECT",
                &f.name,
                span,
                format!("a contract may only observe the program, but this one {what}"),
                vec![
                    "do this in the body of the function, and let the contract check the result"
                        .into(),
                ],
            );
        }
    }

    /// Whether `effect` reaches out of the program from a contract. The tables are a part of the
    /// program, which the contract can read if the function declares them.
    pub(super) fn leaves_contract(&self, effect: &str) -> bool {
        self.in_contract
            && !self.tables.contains_key(effect)
            && !self.handled_effects.iter().any(|h| h.effect == effect)
    }

    /// Checks a `clause` of `kind`, which holds or does not.
    pub(super) fn check_condition(
        &mut self,
        kind: &str,
        clause: &Expr,
        f: &FnDef,
        active_tier: Tier,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let ty = self.check_contract(clause, f, active_tier, env, &TypeExpr::Bool);
        if self.resolve_alias(&ty) != &TypeExpr::Bool {
            self.error(
                "CONTRACT_NOT_BOOL",
                &f.name,
                clause.span(),
                format!(
                    "{kind} clause must evaluate to bool, found {}",
                    ty.display()
                ),
                vec![format!(
                    "ensure each {kind} condition is a boolean predicate"
                )],
            );
        }
    }

    pub(super) fn check_decreases(
        &mut self,
        kind: &str,
        measure: &Expr,
        f: &FnDef,
        active_tier: Tier,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let ty = self.check_contract(measure, f, active_tier, env, &TypeExpr::U64);
        if !ty.is_numeric() {
            self.error(
                "TYPE_MISMATCH",
                &f.name,
                measure.span(),
                format!(
                    "{kind} `decreases` measure must be numeric, found {}",
                    ty.display()
                ),
                vec![],
            );
        }
    }

    /// Refuses an `old` of a variable that did not exist when the function started. The variables
    /// of the contract itself are the same at each time.
    pub(super) fn check_old(
        &mut self,
        inner: &Expr,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        let mut names = BTreeSet::new();
        collect_free_vars_expr(inner, &BTreeSet::new(), &mut names);
        // Contract binders can index entry values, but must not hide an entry parameter.
        if let Some(name) = names.iter().find(|name| {
            self.in_contract
                && env
                    .get(*name)
                    .is_some_and(|info| info.binding_id >= self.contract_from)
                && f.params.iter().any(|p| p.name == **name)
        }) {
            self.error(
                "OLD_SHADOW",
                &f.name,
                span,
                format!("a contract binding shadows parameter '{name}' in `old(...)`"),
                vec![format!("rename the contract binding '{name}'")],
            );
            return;
        }
        let is_new = |name: &&String| {
            let var = env.get(*name).map(|info| info.binding_id);
            var.is_some_and(|var| var < self.contract_from && !self.params.contains(&var))
        };
        if let Some(name) = names.iter().find(is_new) {
            self.error(
                "OLD_OF_LOCAL",
                &f.name,
                span,
                format!(
                    "`old(...)` is a value from the start of the function, and '{name}' did not \
                     exist then"
                ),
                vec![format!(
                    "use a parameter or a table in it, or keep the earlier value of '{name}' in \
                     another variable"
                )],
            );
        }
    }

    /// Refuses that a contract runs `callee`, called `name` there, if that can fail or change a
    /// table.
    pub(super) fn check_contract_call(
        &mut self,
        name: &str,
        callee: &FnDef,
        f: &FnDef,
        span: Span,
    ) {
        if !self.in_contract {
            return;
        }
        if let Some(err) = callee.fails.first() {
            self.contract_effect(
                &format!("calls '{name}', which can fail with `{err}`"),
                f,
                span,
            );
        }
        let uses_table = callee.uses.iter().any(|e| self.tables.contains_key(e));
        if uses_table && self.changes_table(name, callee, |_| true) {
            let what = format!("calls '{name}', which can change a table");
            self.contract_effect(&what, f, span);
        }
    }

    pub(super) fn check_contract_table_call(
        &mut self,
        table: &str,
        method: &str,
        f: &FnDef,
        span: Span,
    ) {
        if !reads_table(method) {
            let what = format!("calls '{table}.{method}', which changes the table");
            self.contract_effect(&what, f, span);
        }
    }

    /// Whether `callee`, called `name` there, can change a table that `is_asked`. The signature does
    /// not tell a function that writes a table from one that reads it.
    pub(super) fn changes_table(
        &mut self,
        name: &str,
        callee: &FnDef,
        is_asked: impl Fn(&str) -> bool,
    ) -> bool {
        // No call shows where a value is dropped.
        let is_drop = |owner: &String, method: &str| {
            method == "drop" && self.impl_traits.contains(&(owner.clone(), "Drop".into()))
        };
        let methods = self.impl_methods.iter();
        let mut drops = methods.filter(|((owner, method), _)| is_drop(owner, method));
        let by_drop = drops.any(|(_, drop)| {
            let mut tables = drop.uses.iter().filter(|e| self.tables.contains_key(*e));
            tables.any(|table| callee.uses.contains(table) && is_asked(table))
        });
        let module = self.module;
        let graph = self
            .call_graph
            .get_or_insert_with(|| CallGraph::build(module));
        let kind = if name == callee.name { "fn" } else { "method" };
        by_drop
            || graph.changes_table(&format!("{kind}:{}", callee.name), |table, method| {
                self.tables.contains_key(table) && is_asked(table) && !reads_table(method)
            })
    }
}
