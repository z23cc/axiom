use super::*;
use crate::opt::generic_types::unlabelled;
use crate::opt::walk::each_expr;

/// The functions that the condition of a type calls or passes on, each with that type.
pub(super) fn condition_fns(m: &Module) -> BTreeMap<String, String> {
    let is_fn = |name: &str| {
        m.items.iter().any(|item| match item {
            Item::Fn(f) => f.name == name,
            Item::ExternFn(f) => f.name == name,
            _ => false,
        })
    };
    let mut found = BTreeMap::new();
    for item in &m.items {
        let Item::TypeAlias(td) = item else { continue };
        let mut condition = Block {
            stmts: Vec::new(),
            tail: Some(Box::new(td.predicate.clone())),
            span: td.span,
        };
        each_expr(&mut condition, &mut |e| {
            if let Expr::Call { callee: name, .. } | Expr::Var(name, _) = e {
                if is_fn(name) {
                    let ty = || td.name.clone();
                    found.entry(name.clone()).or_insert_with(ty);
                }
            }
            true
        });
    }
    found
}

/// The functions that `e` calls whatever its values are. A call in `n == 0 || f(n - 1)` can come
/// to an end.
fn always_called<'e>(e: &'e Expr, out: &mut Vec<&'e str>) {
    match e {
        Expr::Call { callee, args, .. } => {
            out.push(callee);
            args.iter().for_each(|a| always_called(&a.expr, out));
        }
        Expr::MethodCall { args, .. } => {
            args.iter().for_each(|a| always_called(&a.expr, out));
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            always_called(receiver, out);
            args.iter().for_each(|a| always_called(&a.expr, out));
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            always_called(lhs, out);
            if !matches!(op, BinOp::And | BinOp::Or) {
                always_called(rhs, out);
            }
        }
        Expr::Old(e, _)
        | Expr::Unary { expr: e, .. }
        | Expr::FieldAccess { expr: e, .. }
        | Expr::TableIndex { key: e, .. }
        | Expr::Declassify { expr: e, .. }
        | Expr::Sanitize { expr: e, .. }
        | Expr::Comptime { expr: e, .. }
        | Expr::Try { expr: e, .. }
        | Expr::IfExpr { cond: e, .. }
        | Expr::Match { scrutinee: e, .. } => always_called(e, out),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            fields.iter().for_each(|(_, e)| always_called(e, out));
        }
        Expr::VecLit { elems, .. } => elems.iter().for_each(|e| always_called(e, out)),
        Expr::FormatStr { .. }
        | Expr::TierRpc { .. }
        | Expr::Handle { .. }
        | Expr::Closure { .. }
        | Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..)
        | Expr::Hole { .. } => {}
    }
}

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
                // Match Refinements::conditions, including inherited preconditions.
                let mut ty = unlabelled(&p.ty);
                if matches!(&ty, TypeExpr::Named(name) if f.type_params.contains(name)) {
                    continue;
                }
                for _ in 0..self.aliases.len() {
                    let TypeExpr::Named(name) = &ty else { break };
                    let Some(&td) = self.aliases.get(name.as_str()) else {
                        break;
                    };
                    self.follow(&td.predicate, Some(&td.name));
                    ty = unlabelled(&td.base_ty);
                }
            }
            for condition in &f.requires {
                self.follow(condition, None);
            }
            self.path.pop();
        }
    }

    fn follow(&mut self, condition: &Expr, of_type: Option<&'m str>) {
        let mut calls = Vec::new();
        always_called(condition, &mut calls);
        for name in calls {
            self.visit(name, of_type);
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
            quick_fix: None,
            auto_patches: Vec::new(),
        });
    }
}
