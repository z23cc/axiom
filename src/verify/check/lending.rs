//! What a function only borrows. A container is shared by every name for it, so a function that
//! gives a borrowed one a mutable name, or keeps it, could change the value of its caller without
//! a `mut` or a `take` in its signature.
use super::*;
use crate::verify::expr_ty::container_elem_ty;

/// A variable that a value can share its storage with.
#[derive(Clone)]
pub(super) struct Root {
    pub(super) var: usize,
    pub(super) name: String,
}

type Locals = BTreeMap<String, Vec<Root>>;

fn bound_names(pattern: &Pattern, names: &mut Vec<String>) {
    match pattern {
        Pattern::Bind(name) => names.push(name.clone()),
        Pattern::Variant { bind, .. } => names.extend(bind.clone()),
        Pattern::Tuple(parts) | Pattern::Or(parts) => {
            parts.iter().for_each(|part| bound_names(part, names));
        }
        _ => {}
    }
}

impl Checker<'_> {
    /// The variables of `env` that `value` is a name for, or a part of.
    pub(super) fn roots(&self, value: &Expr, env: &BTreeMap<String, VarInfo>) -> Vec<Root> {
        self.roots_in(value, env, &Locals::new())
    }

    fn roots_in(
        &self,
        value: &Expr,
        env: &BTreeMap<String, VarInfo>,
        locals: &Locals,
    ) -> Vec<Root> {
        let of_var = |name: &String| match (locals.get(name), env.get(name)) {
            (Some(roots), _) => roots.clone(),
            (None, Some(info)) => vec![Root {
                var: info.binding_id,
                name: name.clone(),
            }],
            _ => Vec::new(),
        };
        match Self::peel_transparent_expr(value) {
            Expr::Var(name, _) => of_var(name),
            Expr::TableIndex { table, .. } => of_var(table),
            Expr::FieldAccess { expr, .. } => self.roots_in(expr, env, locals),
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let place = env.get(receiver).map(|info| info.ty.clone());
                match self.gives_element(place.as_ref(), method) {
                    true => self.with_default(of_var(receiver), args, env, locals),
                    false => Vec::new(),
                }
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                let place = self.place_ty(receiver, env);
                match self.gives_element(place.as_ref(), method) {
                    true => {
                        let roots = self.roots_in(receiver, env, locals);
                        self.with_default(roots, args, env, locals)
                    }
                    false => Vec::new(),
                }
            }
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => {
                let mut roots = self.tail_roots(then_blk, env, locals);
                roots.extend(self.tail_roots(else_blk, env, locals));
                roots
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let matched = self.roots_in(scrutinee, env, locals);
                let of_arm = |arm: &MatchArm| {
                    if Self::expr_always_terminates(&arm.body) {
                        return Vec::new();
                    }
                    let mut names = Vec::new();
                    bound_names(&arm.pattern, &mut names);
                    let mut locals = locals.clone();
                    locals.extend(names.into_iter().map(|name| (name, matched.clone())));
                    self.roots_in(&arm.body, env, &locals)
                };
                arms.iter().flat_map(of_arm).collect()
            }
            Expr::Handle { body, .. } => self.roots_in(body, env, locals),
            Expr::TierRpc { body, .. } => self.tail_roots(body, env, locals),
            _ => Vec::new(),
        }
    }

    /// `Map.get_or` can also give its default.
    fn with_default(
        &self,
        mut roots: Vec<Root>,
        args: &[CallArg],
        env: &BTreeMap<String, VarInfo>,
        locals: &Locals,
    ) -> Vec<Root> {
        for arg in args.iter().skip(1) {
            roots.extend(self.roots_in(&arg.expr, env, locals));
        }
        roots
    }

    fn tail_roots(
        &self,
        block: &Block,
        env: &BTreeMap<String, VarInfo>,
        locals: &Locals,
    ) -> Vec<Root> {
        let Some(tail) = block
            .tail
            .as_ref()
            .filter(|_| !block_always_terminates(block))
        else {
            return Vec::new();
        };
        let mut locals = locals.clone();
        for stmt in &block.stmts {
            if let Stmt::Let { name, value, .. } = stmt {
                let roots = self.roots_in(value, env, &locals);
                locals.insert(name.clone(), roots);
            }
        }
        self.roots_in(tail, env, &locals)
    }

    fn result_ty(&self, container: &TypeExpr, method: &str) -> Option<TypeExpr> {
        let TypeExpr::Named(owner) = self.resolve_alias(container) else {
            return None;
        };
        Some(builtins::lookup(owner, method, false)?.result(owner))
    }

    /// The type of a variable, or of a part of it, if `e` names one.
    fn place_ty(&self, e: &Expr, env: &BTreeMap<String, VarInfo>) -> Option<TypeExpr> {
        match Self::peel_transparent_expr(e) {
            Expr::Var(name, _) => Some(env.get(name)?.ty.clone()),
            Expr::FieldAccess { expr, field, .. } => {
                let owner = self.place_ty(expr, env)?;
                let TypeExpr::Named(owner) = self.resolve_alias(&owner) else {
                    return None;
                };
                let fields = &self.structs.get(owner)?.fields;
                Some(fields.iter().find(|f| f.name == *field)?.ty.clone())
            }
            Expr::TableIndex { table, .. } => container_elem_ty(&env.get(table)?.ty),
            Expr::MethodCall {
                receiver, method, ..
            } => self.result_ty(&env.get(receiver)?.ty, method),
            Expr::MethodCallExpr {
                receiver, method, ..
            } => self.result_ty(&self.place_ty(receiver, env)?, method),
            _ => None,
        }
    }

    /// Whether `method` of a container of type `ty` gives an element that stays in it.
    fn gives_element(&self, ty: Option<&TypeExpr>, method: &str) -> bool {
        match ty.map(|ty| self.resolve_alias(ty)) {
            Some(map @ TypeExpr::Named(owner)) => {
                let op = builtins::lookup(owner, method, false);
                op.is_some_and(|op| match op.ret {
                    "T" | "V" => !op.mutates,
                    // The vector is a new one, but not what it has from the map.
                    "Vec<V>" => container_elem_ty(map).is_some_and(|ty| self.shares_storage(&ty)),
                    _ => false,
                })
            }
            Some(_) => false,
            None => matches!(method, "get" | "get_or" | "values"),
        }
    }

    /// Whether a change of one copy of a value of type `ty` can change another one.
    pub(super) fn shares_storage(&self, ty: &TypeExpr) -> bool {
        let is_struct =
            matches!(self.resolve_alias(ty), TypeExpr::Named(n) if self.structs.contains_key(n));
        is_struct || self.is_shared_storage(ty)
    }

    /// Whether every name for this storage shares it. The holders of a channel change it together.
    fn is_shared_storage(&self, ty: &TypeExpr) -> bool {
        self.is_non_channel_owned_handle_ty(ty)
    }

    fn is_lent(&self, var: usize) -> bool {
        var < self.contract_from || self.lent.contains(&var)
    }

    /// Notes that the new variables `vars` hold `value` or a part of it.
    pub(super) fn note_borrow(
        &mut self,
        vars: std::ops::Range<usize>,
        value: &Expr,
        env: &BTreeMap<String, VarInfo>,
    ) -> bool {
        let roots = self.roots(value, env);
        let lent = roots.iter().any(|root| self.is_lent(root.var));
        if lent {
            self.lent.extend(vars);
        } else if roots.iter().any(|root| self.is_captured(root.var)) {
            self.note_captured_borrow(vars);
        }
        lent
    }

    /// Checks a change of `value`, which has the type `ty`, through a name of its own or through no
    /// name at all, as in `v[0].push(1)`.
    pub(super) fn check_borrowed_change(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        if !self.is_shared_storage(ty) {
            return;
        }
        let roots = self.roots(value, env);
        if let Some(root) = roots.iter().find(|root| self.is_lent(root.var)) {
            let name = &root.name;
            let mut advice = Vec::new();
            if let Some(param) = f.params.iter().find(|p| p.name == *name) {
                advice.push(format!(
                    "declare the parameter as `mut {name}: {}`, so that callers see the change",
                    param.ty.display()
                ));
            }
            let is_whole = matches!(Self::peel_transparent_expr(value), Expr::Var(..));
            if let TypeExpr::Named(owner) = self.resolve_alias(ty) {
                if is_whole && builtins::lookup(owner, "slice", false).is_some() {
                    advice.push(format!("or change a copy: `{name}.slice(0, {name}.len())`"));
                }
            }
            self.error(
                "MVS_IMMUTABLE_BORROW_AS_MUT",
                &f.name,
                span,
                format!(
                    "this can change what '{name}' holds, but '{}' only borrows it",
                    f.name
                ),
                advice,
            );
            return;
        }
        for root in roots {
            self.note_change(root.var, &root.name);
        }
    }

    /// Checks a change of `part`, which has the type `ty` and is a part of the variable `root`, or
    /// of something without a name.
    pub(super) fn check_part_change(
        &mut self,
        root: Option<&str>,
        part: &Expr,
        ty: &TypeExpr,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
        span: Span,
    ) {
        match root {
            // The name must be `mut` for this.
            Some(name) => {
                if let Some(info) = env.get(name) {
                    self.note_change(info.binding_id, name);
                }
            }
            None => self.check_borrowed_change(part, ty, f, env, span),
        }
    }

    /// Refuses an argument of a `mut self` method that is a part of its receiver.
    pub(super) fn check_receiver_overlap(
        &mut self,
        (receiver, method): (&Expr, &str),
        args: &[CallArg],
        f: &FnDef,
        active_tier: Tier,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let receivers = self.roots(receiver, env);
        for arg in args {
            let roots = self.roots(&arg.expr, env);
            let same = roots
                .iter()
                .find(|root| receivers.iter().any(|other| other.var == root.var));
            let Some(root) = same else {
                continue;
            };
            let moves = self.moves.clone();
            let in_contract = self.in_contract;
            let (ty, _) = self.quietly(|checker| {
                let env = &mut env.clone();
                checker.check_expr(&arg.expr, f, active_tier, env, None, in_contract)
            });
            self.moves = moves;
            if self.shares_storage(&ty) {
                self.error(
                    "MVS_ALIASING_VIOLATION",
                    &f.name,
                    arg.span,
                    format!(
                        "mutable aliasing violation: '{}' is borrowed both mutably and immutably in call to '{method}'",
                        root.name
                    ),
                    vec!["pass a copy, or a value from before the call".into()],
                );
            }
        }
    }
}
