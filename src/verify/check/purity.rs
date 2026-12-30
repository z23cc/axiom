//! Collect resolved edges during type checking. A module boundary is checked on
//! the original owners even when an import was renamed or monomorphized.
use super::*;
use std::collections::VecDeque;

fn belongs(m: &Module, origin: &Option<String>) -> bool {
    m.pure_modules.contains(origin.as_ref().unwrap_or(&m.name))
}

fn violation(name: &str, span: Span, path: &str) -> Diagnostic {
    Diagnostic {
        code: "PURE_EFFECT_VIOLATION".into(),
        severity: "ERROR".into(),
        symbol: name.into(),
        line: span.line,
        col: span.col,
        message: format!("pure module forbids {path}"),
        suggestions: vec![
            "pass state as a value and perform external operations in an ordinary module".into(),
        ],
        auto_patches: vec![],
    }
}

fn general_mut(f: &FnDef, method: bool) -> Option<&Param> {
    let skip = method && f.params.first().is_some_and(|p| p.name == "self");
    f.params
        .iter()
        .skip(usize::from(skip))
        .find(|p| p.mode == ParamMode::Mut)
}

// Check signatures before instantiation, including unused generic methods.
pub(super) fn check_declarations(m: &Module, diagnostics: &mut Vec<Diagnostic>) {
    let check = |f: &FnDef, name: &str, method: bool, diagnostics: &mut Vec<Diagnostic>| {
        if belongs(m, &f.origin_module) {
            if let Some(arg) = general_mut(f, method) {
                diagnostics.push(violation(
                    name,
                    arg.span,
                    &format!("mutable parameter '{}'", arg.name),
                ));
            }
            if !f.uses.is_empty() {
                diagnostics.push(violation(
                    name,
                    f.span,
                    &format!("declared effects of {name}: {}", f.uses.join(", ")),
                ));
            }
        }
    };
    for item in &m.items {
        match item {
            Item::Fn(f) => check(f, &f.name, false, diagnostics),
            Item::Impl(im) => {
                for f in &im.methods {
                    check(
                        f,
                        &format!("{}.{}", im.target_ty, f.name),
                        true,
                        diagnostics,
                    );
                }
            }
            Item::ExternFn(f) if belongs(m, &f.origin_module) => {
                diagnostics.push(violation(&f.name, f.span, "extern declaration"))
            }
            _ => {}
        }
    }
}

#[derive(Default)]
pub(super) struct Graph {
    current: String,
    roots: BTreeSet<String>,
    callers: BTreeMap<String, Vec<(String, Span)>>,
    causes: BTreeMap<String, (Span, String)>,
}

impl Graph {
    pub(super) fn enter(&mut self, m: &Module, f: &FnDef, name: String, method: bool) {
        self.current = name;
        if f.uses.is_empty() && belongs(m, &f.origin_module) {
            self.roots.insert(self.current.clone());
        }
        if !belongs(m, &f.origin_module) {
            if let Some(p) = general_mut(f, method) {
                self.effect("mutable parameter", p.span);
            }
        }
        if let Some(effect) = f.uses.first() {
            self.effect(effect, f.span);
        }
        if f.reactive {
            self.effect("reactive function", f.span);
        }
    }

    pub(super) fn effect(&mut self, effect: &str, span: Span) {
        self.causes
            .entry(self.current.clone())
            .or_insert_with(|| (span, effect.to_owned()));
    }

    pub(super) fn call(&mut self, callee: &str, span: Span) {
        self.callers
            .entry(callee.into())
            .or_default()
            .push((self.current.clone(), span));
    }

    pub(super) fn report(mut self, diagnostics: &mut Vec<Diagnostic>) {
        // Propagate one shortest witness per symbol, including recursive components.
        let mut pending: VecDeque<_> = self.causes.keys().cloned().collect();
        let mut via = BTreeMap::new();
        while let Some(name) = pending.pop_front() {
            if let Some(edges) = self.callers.remove(&name) {
                for (caller, span) in edges {
                    if !self.causes.contains_key(&caller) && !via.contains_key(&caller) {
                        pending.push_back(caller.clone());
                        via.insert(caller, (span, name.clone()));
                    }
                }
            }
        }
        for root in &self.roots {
            let Some((span, _)) = via.get(root).or_else(|| self.causes.get(root)) else {
                continue;
            };
            let mut path = vec![root.as_str()];
            let mut node = root;
            while let Some((_, next)) = via.get(node) {
                path.push(next);
                node = next;
            }
            path.push(&self.causes[node].1);
            diagnostics.push(violation(root, *span, &path.join(" -> ")));
        }
    }
}

impl Checker<'_> {
    pub(super) fn check_mut_receiver(
        &mut self,
        root: Option<&str>,
        method: &FnDef,
        args: &[CallArg],
        caller: &FnDef,
        env: &BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        if let Some(var) = root.and_then(|name| env.get(name)) {
            self.changes.push(var.binding_id);
        }
        if self.module.pure_modules.is_empty() {
            return;
        }
        let unique = root.is_some_and(|name| {
            let Some(var) = env.get(name) else {
                return false;
            };
            let owner = match caller.params.iter().find(|p| p.name == name) {
                Some(p) if p.mode == ParamMode::Mut => {
                    name == "self" && belongs(self.module, &caller.origin_module)
                }
                _ => self.is_owned(var),
            };
            if !var.mutable || !owner || self.moves.shared.others(var.binding_id).next().is_some() {
                return false;
            }
            // The implicit receiver isn't in the explicit argument alias check.
            let mut names = BTreeSet::new();
            for arg in args {
                collect_free_vars_expr(&arg.expr, &BTreeSet::new(), &mut names);
            }
            !names.contains(name)
        });
        if unique {
            return;
        }
        let cause = format!("non-exclusive mutable receiver for '{}'", method.name);
        if belongs(self.module, &method.origin_module) {
            // The method's contract applies even to ordinary importers and tests.
            self.diagnostics.push(violation(&caller.name, span, &cause));
        } else if let Some(graph) = &mut self.purity {
            graph.effect(&cause, span);
        }
    }
}
