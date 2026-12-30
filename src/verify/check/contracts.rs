//! A contract only observes the program. An engine leaves out a clause that is proven and can run
//! another one again, so the program has to do the same with it and without it.
use super::*;

/// The operations of a table that leave it as it is.
fn reads_table(method: &str) -> bool {
    builtins::lookup("Table", method, false).is_some_and(|op| !op.mutates)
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
        let mut env = self.captured_env(env);
        for info in env.values_mut() {
            info.mutable = false;
        }
        let moves = self.moves.clone();
        // A handler outside of the contract would run its operations in the program.
        let handled = std::mem::take(&mut self.handled_effects);
        // A loop in a contract has a contract of its own.
        let outer = std::mem::replace(&mut self.in_contract, true);
        let before = self.diagnostics.len();
        let ty = self.check_expr(clause, f, active_tier, &mut env, Some(expected), true);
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
            && !self.handled_effects.iter().any(|h| h == effect)
    }

    /// Refuses that a contract runs `callee`, called `name` there, if that has an effect.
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
        for effect in &callee.uses {
            if self.leaves_contract(effect) {
                let what = format!("calls '{name}', which uses `{effect}`");
                self.contract_effect(&what, f, span);
            }
        }
        let uses_table = callee.uses.iter().any(|e| self.tables.contains_key(e));
        if uses_table && self.changes_table(name, callee) {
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

    /// Refuses a mutable name in a contract for what `value` only borrows from the program.
    pub(super) fn check_contract_alias(
        &mut self,
        var: &VarInfo,
        value: &Expr,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        if self.in_contract
            && var.mutable
            && self.is_owned_heap_handle_ty(&var.ty)
            && self.contract_borrows(value, env)
        {
            let what = "can change what it only borrows through a `mut` name";
            self.contract_effect(what, f, value.span());
        }
    }

    /// Refuses a mutating method in a contract on a `receiver` without a name, such as `v[0]`.
    pub(super) fn check_contract_element(
        &mut self,
        receiver: &Expr,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        if self.in_contract && self.contract_borrows(receiver, env) {
            self.contract_effect("changes an element that it only borrows", f, span);
        }
    }

    fn contract_borrows(&self, value: &Expr, env: &BTreeMap<String, VarInfo>) -> bool {
        let value = Self::peel_transparent_expr(value);
        matches!(value, Expr::TableIndex { table, .. } if env.contains_key(table))
            || self.expr_may_borrow_handle(value, env)
    }

    /// The signature does not tell a function that writes a table from one that reads it.
    fn changes_table(&mut self, name: &str, callee: &FnDef) -> bool {
        let module = self.module;
        let graph = self
            .call_graph
            .get_or_insert_with(|| CallGraph::build(module));
        let kind = if name == callee.name { "fn" } else { "method" };
        graph.changes_table(&format!("{kind}:{}", callee.name), |table, method| {
            self.tables.contains_key(table) && !reads_table(method)
        })
    }
}
