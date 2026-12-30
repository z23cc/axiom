//! Which expressions can give a variable another value. Two variables of a vector share its
//! elements, so a write to an element does not count.

use super::walk::{expr_parts, stmt_parts, Part};
use super::*;

/// The number of `self` among the parameters of a method.
const SELF: usize = usize::MAX;

/// The `mut` parameters whose variable in the caller can have another value after the call.
#[derive(Default)]
pub(super) struct ReplacedParams {
    fns: BTreeSet<(String, usize)>,
    /// By the name of the method alone.
    methods: BTreeSet<(String, usize)>,
}

impl ReplacedParams {
    pub(super) fn of(m: &Module) -> Self {
        let mut open = Vec::new();
        let mut add = |f: &FnDef, is_method: bool| {
            let mut nth = 0;
            for param in &f.params {
                let number = match param.name.as_str() {
                    "self" => SELF,
                    _ => {
                        nth += 1;
                        nth - 1
                    }
                };
                if param.mode == ParamMode::Mut {
                    let key = (f.name.clone(), number);
                    open.push((is_method, key, param.name.clone(), f.body.clone()));
                }
            }
        };
        for item in &m.items {
            match item {
                Item::Fn(f) => add(f, false),
                Item::Impl(im) => im.methods.iter().for_each(|f| add(f, true)),
                _ => {}
            }
        }

        let mut found = Self::default();
        loop {
            let before = open.len();
            open.retain_mut(|(is_method, key, name, body)| {
                let names = BTreeSet::from([name.clone()]);
                let replaced = found.block(body, &names, &|_| false);
                if replaced {
                    let keys = match is_method {
                        true => &mut found.methods,
                        false => &mut found.fns,
                    };
                    keys.insert(key.clone());
                }
                !replaced
            });
            if open.len() == before {
                return found;
            }
        }
    }

    pub(super) fn by_fn(&self, name: &str, nth: usize) -> bool {
        self.fns.contains(&(name.to_string(), nth))
    }

    pub(super) fn by_method(&self, name: &str, nth: usize) -> bool {
        self.methods.contains(&(name.to_string(), nth))
    }

    pub(super) fn block(
        &self,
        b: &mut Block,
        names: &BTreeSet<String>,
        is_closure: &dyn Fn(&str) -> bool,
    ) -> bool {
        b.stmts.iter_mut().any(|stmt| {
            if let Stmt::Assign {
                target: LValue::Var(name, _) | LValue::Field { base: name, .. },
                ..
            } = stmt
            {
                if names.contains(name) {
                    return true;
                }
            }
            let mut found = false;
            stmt_parts(stmt, &mut |part| {
                found |= self.part(part, names, is_closure)
            });
            found
        }) || (b.tail.as_mut()).is_some_and(|tail| self.expr(tail, names, is_closure))
    }

    fn part(
        &self,
        part: Part<'_>,
        names: &BTreeSet<String>,
        is_closure: &dyn Fn(&str) -> bool,
    ) -> bool {
        match part {
            Part::Expr(e) => self.expr(e, names, is_closure),
            Part::Block(b) => self.block(b, names, is_closure),
        }
    }

    /// Whether `e` can give one of the variables in `names` another value. `is_closure` tells the
    /// variables with a closure, which can change anything when it runs.
    pub(super) fn expr(
        &self,
        e: &mut Expr,
        names: &BTreeSet<String>,
        is_closure: &dyn Fn(&str) -> bool,
    ) -> bool {
        let named = |e: &Expr| root(e).is_some_and(|name| names.contains(name));
        let args = |args: &[CallArg], replaced: &dyn Fn(usize) -> bool| {
            let mut args = args.iter().enumerate();
            args.any(|(nth, arg)| named(&arg.expr) && replaced(nth))
        };
        let found = match e {
            Expr::Var(name, _) => is_closure(name),
            Expr::Call {
                callee, args: a, ..
            } => is_closure(callee) || args(a, &|nth| self.by_fn(callee, nth)),
            Expr::MethodCall {
                receiver,
                method,
                args: a,
                ..
            } => {
                (names.contains(receiver) && self.by_method(method, SELF))
                    || args(a, &|nth| self.by_method(method, nth))
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args: a,
                ..
            } => {
                (named(receiver) && self.by_method(method, SELF))
                    || args(a, &|nth| self.by_method(method, nth))
            }
            _ => false,
        };
        let mut inside = false;
        if !found {
            expr_parts(e, &mut |part| inside |= self.part(part, names, is_closure));
        }
        found || inside
    }
}

fn root(e: &Expr) -> Option<&str> {
    match e {
        Expr::Var(name, _) => Some(name),
        Expr::FieldAccess { expr, .. } => root(expr),
        _ => None,
    }
}

/// The variables that `e` reads.
pub(super) fn names_in(e: &mut Expr) -> BTreeSet<String> {
    fn part(at: Part<'_>, names: &mut BTreeSet<String>) {
        match at {
            Part::Expr(e) => {
                match e {
                    Expr::Var(name, _)
                    | Expr::TableIndex { table: name, .. }
                    | Expr::MethodCall { receiver: name, .. }
                    | Expr::Call { callee: name, .. } => {
                        names.insert(name.clone());
                    }
                    _ => {}
                }
                expr_parts(e, &mut |p| part(p, names));
            }
            Part::Block(b) => {
                for stmt in &mut b.stmts {
                    stmt_parts(stmt, &mut |p| part(p, names));
                }
                if let Some(tail) = &mut b.tail {
                    part(Part::Expr(tail), names);
                }
            }
        }
    }
    let mut names = BTreeSet::new();
    part(Part::Expr(e), &mut names);
    names
}
