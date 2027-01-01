//! Where the effects of the code go. A signature tells everything that its function does, so each
//! effect ends in a contract that refuses it, in the `handle` around it, in the closure that has
//! it, or in the `uses` of the function.
use super::*;
use crate::opt::generic_fns::source_callee;

/// Polymorphic effect parameter bindings collected across callback arguments of one call.
pub(super) struct PolyEffects<'a> {
    pub(super) params: &'a [String],
    pub(super) bound: &'a mut BTreeMap<String, BTreeSet<String>>,
}

/// What a closure does when it runs.
#[derive(Clone, Default)]
pub(super) struct ClosureFacts {
    pub uses: BTreeSet<String>,
    /// The variables that it captures and changes, with the binding id of each.
    pub(super) changes: BTreeMap<usize, String>,
    /// The containers that it captures and the tables that it uses.
    pub(super) used: BTreeSet<races::Use>,
    /// The changes of outer containers that can drop their elements.
    pub(super) drops: BTreeSet<loans::Change>,
    pub(super) performs: performed::Performs,
}

/// An effect with a `handle` around the code.
pub(super) struct Handled {
    pub(super) effect: String,
    /// What its arms change when the code performs it.
    pub(super) changes: BTreeSet<loans::Change>,
}

/// The type of an argument of a closure, and whether it is only a guess.
pub(super) type ArgTy = (TypeExpr, bool);

/// The variable that holds a closure, whether a contract runs it, and what it gets.
pub(super) type RunKey = (usize, bool, Vec<(String, bool)>);

/// What a closure in a variable returns and does for arguments of some types.
#[derive(Clone)]
pub(super) struct ClosureRun {
    pub(super) ret: TypeExpr,
    pub(super) facts: ClosureFacts,
}

/// The closure whose body is checked now.
pub(super) struct ClosureFrame {
    /// The variables with a smaller binding id are from around the closure.
    first_id: usize,
    /// The names in the closure for parts of these variables.
    borrows: BTreeSet<usize>,
    pub(super) facts: ClosureFacts,
}

impl ClosureFrame {
    pub(super) fn is_captured(&self, var: usize) -> bool {
        self.is_outside(var) || self.borrows.contains(&var)
    }

    pub(super) fn is_outside(&self, var: usize) -> bool {
        var < self.first_id
    }
}

/// Where an expression is in the source: its span, and how many calls come before it in a chain
/// like `a().b().c()`, which all have the span of the first.
pub(super) type Place = (usize, usize, usize, usize, usize);

pub(super) fn place(e: &Expr) -> Place {
    let span = e.span();
    let (mut first, mut calls) = (e, 0);
    while let Expr::MethodCallExpr { receiver, .. } = first {
        (first, calls) = (receiver, calls + 1);
    }
    (span.start, span.end, span.line, span.col, calls)
}

pub(super) fn quoted(names: impl IntoIterator<Item = String>) -> String {
    let names: Vec<_> = names.into_iter().map(|name| format!("`{name}`")).collect();
    names.join(", ")
}

impl Checker<'_> {
    pub(super) fn require_effect(&mut self, effect: &str, f: &FnDef, span: Span) {
        if self.leaves_contract(effect) {
            self.contract_effect(&format!("uses `{effect}`"), f, span);
        } else if !self.takes_effect(effect, f) {
            self.error(
                "UNDECLARED_EFFECT",
                &f.name,
                span,
                format!(
                    "function '{}' uses capability '{effect}' which is not declared in `uses {{ ... }}`",
                    f.name
                ),
                self.effect_advice(effect, f),
            );
        }
    }

    /// Requires the `effect` of what is called `name` here.
    pub(super) fn require_call_effect(&mut self, name: &str, effect: &str, f: &FnDef, span: Span) {
        let called = crate::opt::shorthand::outside_source(name);
        let name = called.as_deref().unwrap_or_else(|| source_callee(name));
        if self.leaves_contract(effect) {
            self.contract_effect(&format!("calls '{name}', which uses `{effect}`"), f, span);
        } else if !self.takes_effect(effect, f) {
            self.error(
                "UNDECLARED_EFFECT",
                &f.name,
                span,
                format!(
                    "calling '{name}' requires effect '{effect}', which is not declared in '{}'`s `uses {{ ... }}`",
                    f.name
                ),
                self.effect_advice(effect, f),
            );
        }
    }

    /// Requires that `f` declares the failures of `callee`, called `name` there.
    pub(super) fn require_failures(&mut self, name: &str, callee: &FnDef, f: &FnDef, span: Span) {
        if self.in_contract {
            return;
        }
        for err in callee.fails.iter().filter(|err| !f.fails.contains(err)) {
            self.error(
                "UNDECLARED_FAILURE",
                &f.name,
                span,
                format!(
                    "calling '{name}' may fail with '{err}', not declared in '{}'`s `fails {{ ... }}`",
                    f.name
                ),
                vec![format!(
                    "add `{err}` to `fails {{ ... }}` on function '{}'",
                    f.name
                )],
            );
        }
    }

    /// Whether something around the code accounts for its `effect`.
    fn takes_effect(&mut self, effect: &str, f: &FnDef) -> bool {
        if self.run_arms(effect) {
            return true;
        }
        if let Some(closure) = &mut self.closure {
            closure.facts.uses.insert(effect.to_string());
            return true;
        }
        f.uses.iter().any(|u| u == effect)
    }

    /// Makes the changes of the arms that can run when the code here performs `effect`. Tells
    /// whether there is a `handle` for it.
    fn run_arms(&mut self, effect: &str) -> bool {
        let mut handled = self.handled_effects.iter().rev();
        let changes = handled.find(|handled| handled.effect == effect);
        let Some(changes) = changes.map(|handled| handled.changes.clone()) else {
            return false;
        };
        self.change_places(changes);
        true
    }

    /// Refuses a call that performs the effects `uses` when its `operands` lose what they hold
    /// before it can read them.
    pub(super) fn check_operands_stay_during(
        &mut self,
        uses: &[String],
        operands: &[Operand],
        f: &FnDef,
    ) {
        for effect in uses {
            self.run_arms(effect);
        }
        self.check_operands_stay(operands, f);
    }

    /// What the arms with these `facts` change when one of them runs, also through the arms of the
    /// handlers around them.
    pub(super) fn changes_of_arms<'a>(
        &self,
        facts: impl Iterator<Item = &'a ClosureFacts>,
    ) -> BTreeSet<loans::Change> {
        let mut changes = BTreeSet::new();
        for facts in facts {
            changes.extend(facts.drops.iter().cloned());
            let outer = self.handled_effects.iter();
            let outer = outer.filter(|handled| facts.uses.contains(&handled.effect));
            changes.extend(outer.flat_map(|handled| handled.changes.iter().cloned()));
        }
        changes
    }

    fn effect_advice(&self, effect: &str, f: &FnDef) -> Vec<String> {
        let origin = f.origin_module.as_ref().unwrap_or(&self.module.name);
        if self.module.pure_modules.contains(origin) {
            return vec![format!(
                "'{origin}' is a pure module: do this in another module and pass the result as a value"
            )];
        }
        vec![format!(
            "add `{effect}` to `uses {{ ... }}` on function '{}'",
            f.name
        )]
    }

    /// Requires what a callee with only a signature can do: a function parameter, or the method of
    /// a trait bound.
    pub(super) fn call_signature(&mut self, name: &str, uses: &[String], f: &FnDef, span: Span) {
        for effect in uses {
            if self.in_contract && self.tables.contains_key(effect) {
                let what = format!("calls '{name}', which can change a table");
                self.contract_effect(&what, f, span);
            }
            self.require_call_effect(name, effect, f, span);
        }
        let facts = self.facts_of_signature(uses);
        self.note_facts(&facts, span);
    }

    /// Checks `body` as the body of a closure, and tells what it does each time that it runs.
    pub(super) fn in_closure<T>(
        &mut self,
        check: impl FnOnce(&mut Self) -> T,
    ) -> (T, ClosureFacts) {
        // The closure can also run outside of a `handle` that is around it here.
        let handled = std::mem::take(&mut self.handled_effects);
        let first_id = self.next_binding_id;
        let outer = self.closure.replace(ClosureFrame {
            first_id,
            borrows: BTreeSet::new(),
            facts: ClosureFacts::default(),
        });
        let (changes, used) = (self.changes.len(), self.used.len());
        let (checked, performs) = self.performed_by(None, check);
        self.changes.truncate(changes);
        let used = self.uses_of_closure(used, first_id);
        let closure = std::mem::replace(&mut self.closure, outer);
        self.handled_effects = handled;
        let facts = closure.map(|c| c.facts).unwrap_or_default();
        let facts = ClosureFacts {
            used,
            performs,
            ..facts
        };
        (checked, facts)
    }

    /// Adds what a closure does to what this code does.
    pub(super) fn run_closure(&mut self, name: &str, facts: &ClosureFacts, f: &FnDef, span: Span) {
        for effect in &facts.uses {
            self.require_call_effect(name, effect, f, span);
        }
        for (var, name) in &facts.changes {
            self.note_change(*var, name);
        }
        self.change_places(facts.drops.clone());
        self.note_facts(facts, span);
    }

    /// Checks the call of the closure in the variable `name` with arguments of the types `gets`, and
    /// tells what it returns. Without its code it was counted where it was made.
    pub(super) fn call_closure(
        &mut self,
        (name, closure): (&str, usize),
        gets: &[ArgTy],
        f: &FnDef,
        active_tier: Tier,
        span: Span,
    ) -> Option<TypeExpr> {
        let Some(code) = self.closure_code.get(&closure).cloned() else {
            // The check of each of these closures took its parameters as `u64`.
            if gets.iter().any(|(ty, _)| self.shares_storage(ty)) {
                self.refuse_one_of_several(name, "what it does with this value", f, span);
            }
            // Something can borrow from a container after the closures were made. They can also
            // perform each effect that has a handler here.
            let mut changes = (self.closure_changes.get(&closure).cloned()).unwrap_or_default();
            let arms = self.handled_effects.iter();
            changes.extend(arms.flat_map(|handled| handled.changes.iter().cloned()));
            self.change_places(changes);
            return None;
        };
        let run = self.check_run((name, closure), &code, gets, f, active_tier, span);
        let facts = &run.as_ref()?.facts;
        if !self.moves.loans.is_expired(closure) {
            for effect in &facts.uses {
                self.run_arms(effect);
            }
            // It can read what it borrows after an arm ran.
            self.refuse_expired_element(name, closure, f, span);
        }
        self.run_closure(name, facts, f, span);
        run.map(|run| run.ret)
    }

    /// Checks the closure `code` for arguments of the types `gets`, which its `let` could only
    /// guess. Gives nothing if it was refused.
    fn check_run(
        &mut self,
        (name, closure): (&str, usize),
        code: &ClosureCode,
        gets: &[ArgTy],
        f: &FnDef,
        active_tier: Tier,
        span: Span,
    ) -> Option<ClosureRun> {
        let types = gets.iter().map(|(ty, guessed)| (ty.display(), *guessed));
        let key = (closure, self.in_contract, types.collect());
        if let Some(run) = self.closure_runs.get(&key) {
            return Some(run.clone());
        }
        let mut env = code.env.clone();
        for (param, (ty, guessed)) in code.params.iter().zip(gets) {
            let mut var = self.new_var(ty.clone(), false, false, false);
            var.guessed = *guessed;
            // A closure has no types for its parameters.
            var.unwritten_elems = true;
            // It borrows its arguments, as each callback does.
            self.lent.insert(var.binding_id);
            env.insert(param.clone(), var);
        }
        if self.in_contract && !code.in_contract {
            // The check of the closure did not know of the contract that runs it.
            let (_, found) = self.quietly(|checker| {
                checker.check_observer(&code.body, f, active_tier, &env, None);
            });
            if let Some(refused) = found.iter().find(|d| d.code == "CONTRACT_EFFECT") {
                let what = format!(
                    "runs the closure '{name}', which does more at line {}: {}",
                    refused.line, refused.message
                );
                self.contract_effect(&what, f, span);
                return None;
            }
        }
        let in_contract = self.in_contract;
        // The call checks what the closure borrows.
        let expired = self.moves.loans.set_expired(Default::default());
        let ((ret, facts), found) = self.quietly(|checker| {
            checker.check_closure_body(&code.body, f, active_tier, env, None, in_contract)
        });
        self.moves.loans.set_expired(expired);
        let place = |d: &Diagnostic| (d.code.clone(), d.line, d.col);
        for d in found {
            if !self.diagnostics.iter().any(|old| place(old) == place(&d)) {
                self.diagnostics.push(d);
            }
        }
        let run = ClosureRun { ret, facts };
        self.closure_runs.insert(key, run.clone());
        Some(run)
    }

    /// Runs `check` without a report of what it finds, which this gives.
    pub(super) fn quietly<T>(
        &mut self,
        check: impl FnOnce(&mut Self) -> T,
    ) -> (T, Vec<Diagnostic>) {
        let (reported, holes) = (self.diagnostics.len(), self.holes.len());
        let checked = check(self);
        self.holes.truncate(holes);
        (checked, self.diagnostics.split_off(reported))
    }

    /// Refuses a callback that does more than its caller tells. `place` runs it, and its type there
    /// has only the effects `declared`. When `poly` is supplied and `declared` contains effect
    /// parameters, any extra effects performed by the callback bind into those effect parameters
    /// so the enclosing call propagates them to the caller's `uses` / `handle` scope.
    pub(super) fn check_callback(
        &mut self,
        (callback, facts): (&str, &ClosureFacts),
        (place, declared): (&str, &[String]),
        poly: Option<&mut PolyEffects<'_>>,
        f: &FnDef,
        span: Span,
    ) {
        let (leaving, uses): (Vec<_>, Vec<_>) =
            (facts.uses.iter().cloned()).partition(|e| self.leaves_contract(e));
        for effect in leaving {
            self.contract_effect(&format!("runs {callback}, which uses `{effect}`"), f, span);
        }
        let mut poly_vars: Vec<&str> = Vec::new();
        let mut concrete_declared: Vec<&str> = Vec::new();
        for d in declared {
            if poly
                .as_ref()
                .is_some_and(|p| p.params.iter().any(|ep| ep == d))
            {
                poly_vars.push(d.as_str());
            } else {
                concrete_declared.push(d.as_str());
            }
        }
        let undeclared: Vec<_> = uses
            .into_iter()
            .filter(|e| !concrete_declared.contains(&e.as_str()))
            .collect();
        if !undeclared.is_empty() {
            if let Some(poly) = poly
                && !poly_vars.is_empty()
            {
                for ep in poly_vars {
                    poly.bound
                        .entry(ep.to_owned())
                        .or_default()
                        .extend(undeclared.iter().cloned());
                }
            } else {
                let uses = quoted(undeclared.iter().cloned());
                let allowed = match declared {
                    [] => "a callback without effects".to_string(),
                    _ => format!(
                        "a callback that uses only {}",
                        quoted(declared.iter().cloned())
                    ),
                };
                self.error(
                    "CALLBACK_EFFECT",
                    &f.name,
                    span,
                    format!("{callback} uses {uses}, but {place} takes {allowed}"),
                    vec![
                        "do this in a `for` loop or a `match` of this function".into(),
                        format!(
                            "or let a function of your own declare it: `f: fn(...) -> ... uses {{ {} }}`",
                            undeclared.join(", ")
                        ),
                    ],
                );
            }
        }
        if !facts.changes.is_empty() {
            let changes = quoted(facts.changes.values().cloned());
            self.error(
                "CALLBACK_EFFECT",
                &f.name,
                span,
                format!(
                    "{callback} changes {changes}, but a callback can only read what it captures"
                ),
                vec!["let the callback return the new value, or use a `for` loop".into()],
            );
        }
        self.note_facts(facts, span);
    }

    fn refuse_one_of_several(&mut self, name: &str, unknown: &str, f: &FnDef, span: Span) {
        self.error(
            "CALLBACK_EFFECT",
            &f.name,
            span,
            format!("'{name}' can hold one of several closures, so {unknown} is not known"),
            vec!["make one closure and let its body choose what to do".into()],
        );
    }

    /// Checks the closure in the variable `name` as a callback that gets arguments of the types
    /// `gets`, and tells what it returns and does.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_closure_callback(
        &mut self,
        (name, closure): (&str, usize),
        gets: &[ArgTy],
        place: (&str, &[String]),
        poly: Option<&mut PolyEffects<'_>>,
        f: &FnDef,
        active_tier: Tier,
        span: Span,
    ) -> Option<ClosureRun> {
        let Some(code) = self.closure_code.get(&closure).cloned() else {
            self.refuse_one_of_several(name, "what it does", f, span);
            return None;
        };
        let run = self.check_run((name, closure), &code, gets, f, active_tier, span)?;
        let callback = format!("the closure '{name}'");
        self.check_callback((&callback, &run.facts), place, poly, f, span);
        Some(run)
    }

    /// Checks the function `callee` as a callback.
    pub(super) fn check_fn_callback(
        &mut self,
        callee: &FnDef,
        place: (&str, &[String]),
        poly: Option<&mut PolyEffects<'_>>,
        f: &FnDef,
        span: Span,
    ) {
        self.check_contract_call(&callee.name, callee, f, span);
        self.require_failures(&callee.name, callee, f, span);
        let facts = self.facts_of_fn(&callee.name, callee);
        let callback = format!("function '{}'", callee.name);
        self.check_callback((&callback, &facts), place, poly, f, span);
        let changed = callee.params.iter().find(|p| p.mode != ParamMode::Read);
        if let Some(param) = changed {
            let mode = match param.mode {
                ParamMode::Mut => "mut",
                _ => "take",
            };
            self.error(
                "CALLBACK_EFFECT",
                &f.name,
                span,
                format!(
                    "{callback} declares `{mode} {}`, but a callback only reads its arguments",
                    param.name
                ),
                vec!["let the callback return the new value".into()],
            );
        }
    }

    /// Notes that something else takes the value of `e`, so nothing drops it here.
    pub(super) fn keep(&mut self, e: &Expr) {
        let e = Self::peel_transparent_expr(e);
        match e {
            Expr::Call { .. }
            | Expr::MethodCall { .. }
            | Expr::MethodCallExpr { .. }
            | Expr::Try { .. } => {
                self.kept.insert(place(e));
            }
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                self.kept.insert(place(e));
                fields.iter().for_each(|(_, value)| self.keep(value));
            }
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => {
                let tails = [then_blk, else_blk].map(|block| block.tail.as_deref());
                tails.into_iter().flatten().for_each(|tail| self.keep(tail));
            }
            Expr::Match { arms, .. } => arms.iter().for_each(|arm| self.keep(&arm.body)),
            Expr::Handle { body, .. } => self.keep(body),
            Expr::TierRpc { body, .. } => body.tail.iter().for_each(|tail| self.keep(tail)),
            _ => {}
        }
    }

    /// Requires the effects of dropping the value of `e`, if `e` makes a new one of type `ty` that
    /// nothing takes.
    pub(super) fn check_dropped(
        &mut self,
        e: &Expr,
        ty: &TypeExpr,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        if self.makes_new(e, env) && !self.kept.contains(&place(e)) {
            self.require_drop_effects(ty, f, e.span());
        }
    }

    fn makes_new(&self, e: &Expr, env: &BTreeMap<String, VarInfo>) -> bool {
        match e {
            Expr::Call { .. } | Expr::StructLit { .. } | Expr::VariantLit { .. } => true,
            Expr::MethodCall { .. } | Expr::MethodCallExpr { .. } => self.roots(e, env).is_empty(),
            Expr::Try { expr, .. } => self.makes_new(expr, env),
            _ => false,
        }
    }

    /// Notes that this code changes the variable `var`, called `name`.
    pub(super) fn note_change(&mut self, var: usize, name: &str) {
        self.changes.push((var, false));
        if let Some(closure) = &mut self.closure
            && closure.is_captured(var)
        {
            closure.facts.changes.insert(var, name.to_string());
        }
    }

    /// Whether what the variable `var` holds was changed or moved after the first `changes` changes.
    pub(super) fn changed_since(&self, changes: usize, var: usize) -> bool {
        let same = |other: usize| self.moves.shared.others(other).any(|shared| shared == var);
        let mut later = self.changes[changes..].iter();
        later.any(|&(changed, _)| changed == var || same(changed))
    }

    pub(super) fn note_captured_borrow(&mut self, vars: std::ops::Range<usize>) {
        if let Some(closure) = &mut self.closure {
            closure.borrows.extend(vars);
        }
    }

    pub(super) fn is_captured(&self, var: usize) -> bool {
        (self.closure.as_ref()).is_some_and(|closure| closure.is_captured(var))
    }
}
