use super::*;
use crate::verify::effects::collect_expr_calls;

/// The functions whose call needs, before it starts, that another call of the same function has
/// ended, such as `g` in `type A = u64 where g(self); fn g(x: A) -> bool { true }`.
pub(super) fn circular_conditions(m: &Module) -> Vec<Diagnostic> {
    let mut search = Search {
        fns: BTreeMap::new(),
        aliases: BTreeMap::new(),
        visited: BTreeSet::new(),
        path: Vec::new(),
        found: Vec::new(),
    };
    for item in &m.items {
        match item {
            Item::Fn(f) => {
                search.fns.insert(&f.name, f);
            }
            Item::TypeAlias(td) => {
                search.aliases.insert(&td.name, td);
            }
            _ => {}
        }
    }
    for item in &m.items {
        if let Item::Fn(f) = item {
            search.visit(&f.name, None);
        }
    }
    search.found
}

struct Search<'m> {
    fns: BTreeMap<&'m str, &'m FnDef>,
    aliases: BTreeMap<&'m str, &'m RefinementTypeDef>,
    visited: BTreeSet<&'m str>,
    /// Each function with the type of which the condition calls it, if it is not in a `requires`.
    path: Vec<(&'m FnDef, Option<&'m str>)>,
    found: Vec<Diagnostic>,
}

impl<'m> Search<'m> {
    fn visit(&mut self, name: &str, called_by: Option<&'m str>) {
        let Some(&f) = self.fns.get(name) else {
            return;
        };
        if let Some(start) = self.path.iter().position(|(f, _)| f.name == name) {
            self.report(start, called_by);
        } else if self.visited.insert(&f.name) {
            self.path.push((f, called_by));
            for p in &f.params {
                let TypeExpr::Named(ty) = &p.ty else {
                    continue;
                };
                if let Some(&td) = self.aliases.get(ty.as_str()) {
                    self.follow(&td.predicate, Some(&td.name));
                }
            }
            for condition in &f.requires {
                self.follow(condition, None);
            }
            self.path.pop();
        }
    }

    fn follow(&mut self, condition: &Expr, of_type: Option<&'m str>) {
        let mut calls = BTreeSet::new();
        collect_expr_calls(condition, &mut calls);
        for call in &calls {
            if let Some(name) = call.strip_prefix("fn:") {
                self.visit(name, of_type);
            }
        }
    }

    fn report(&mut self, start: usize, closed_by: Option<&'m str>) {
        let first = self.path[start].0;
        let mut path = first.name.clone();
        let rest = self.path[start + 1..].iter().copied();
        for (f, called_by) in rest.chain([(first, closed_by)]) {
            if let Some(ty) = called_by {
                path = format!("{path} -> {ty}");
            }
            path = format!("{path} -> {}", f.name);
        }
        self.found.push(Diagnostic {
            code: "CIRCULAR_CONDITION".into(),
            severity: "ERROR".into(),
            symbol: first.name.clone(),
            line: first.span.line,
            col: first.span.col,
            message: format!(
                "a condition on calls of '{0}' calls '{0}' itself: {path}",
                first.name
            ),
            suggestions: vec![
                "call a function there that has no such condition on its parameters".into(),
            ],
            auto_patches: Vec::new(),
        });
    }
}
