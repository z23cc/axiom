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

type Parameter = (Option<String>, performed::FnPlace, String);

fn parameter(f: &FnDef, name: &str) -> Parameter {
    (
        f.origin_module.clone(),
        (f.name.clone(), f.span.place()),
        name.into(),
    )
}

// Assigning a handle replaces the caller's binding. Mutating its contents needs no write-back.
#[derive(Default)]
pub(super) struct Replacements {
    assigned: BTreeSet<Parameter>,
    forwarded: BTreeMap<Parameter, Vec<Parameter>>,
    elements: Vec<(Parameter, Expr, Expr, String, Span)>,
}

impl Replacements {
    pub(super) fn assign(&mut self, f: &FnDef, name: &str) {
        self.assigned.insert(parameter(f, name));
    }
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
                    self.branch_roots(&arm.body, env, &locals)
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
        self.branch_roots(tail, env, &locals)
    }

    /// The roots of the `value` of a branch, which moves a variable that owns memory.
    fn branch_roots(
        &self,
        value: &Expr,
        env: &BTreeMap<String, VarInfo>,
        locals: &Locals,
    ) -> Vec<Root> {
        match Self::peel_transparent_expr(value) {
            Expr::Var(name, _)
                if !locals.contains_key(name)
                    && (env.get(name)).is_some_and(|v| self.is_owned_heap_handle_ty(&v.ty)) =>
            {
                Vec::new()
            }
            _ => self.roots_in(value, env, locals),
        }
    }

    fn result_ty(&self, container: &TypeExpr, method: &str) -> Option<TypeExpr> {
        let TypeExpr::Named(owner) = self.resolve_alias(container) else {
            return None;
        };
        Some(builtins::lookup(owner, method, false)?.result(owner))
    }

    /// The type of a variable, or of a part of it, if `e` names one.
    pub(super) fn place_ty(&self, e: &Expr, env: &BTreeMap<String, VarInfo>) -> Option<TypeExpr> {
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
    pub(super) fn gives_element(&self, ty: Option<&TypeExpr>, method: &str) -> bool {
        match ty.map(|ty| self.resolve_alias(ty)) {
            Some(TypeExpr::Secret(_, ty) | TypeExpr::Tainted(ty)) => {
                self.gives_element(Some(ty), method)
            }
            Some(map @ TypeExpr::Named(owner)) => {
                let op = builtins::lookup(owner, method, false);
                op.is_some_and(|op| match op.name {
                    // Specialized vectors spell out the result type of get.
                    "get" | "get_or" => op.owner == "Map" || op.owner.starts_with("Vec"),
                    // The vector is a new one, but not what it has from the map.
                    "values" => container_elem_ty(map).is_some_and(|ty| self.shares_storage(&ty)),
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

    /// A container can drop the old element after evaluating all operands of a write.
    /// The alias pairs already follow the element through bindings, branches and loops.
    pub(super) fn end_element_borrows(
        &mut self,
        name: &str,
        change: &str,
        span: Span,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        let Some(owner) = env.get(name) else { return };
        if !self
            .types
            .has_part(&owner.ty, &|ty| self.is_container_ty(ty))
        {
            return;
        }
        let shared = &self.moves.shared;
        let borrowers = shared.others(owner.binding_id).collect::<BTreeSet<_>>();
        if borrowers.is_empty() {
            return;
        }
        for var in env.values() {
            if borrowers.contains(&var.binding_id)
                && !self.is_owned(var)
                && self
                    .types
                    .has_part(&var.ty, &|ty| self.custom_drop(ty).is_some())
            {
                self.moves
                    .moved
                    .entry(var.binding_id)
                    .or_insert_with(|| Move {
                        line: span.line,
                        direct: false,
                        invalidated_by: Some(format!("{name}{change}").into()),
                    });
            }
        }
        self.sync_env_moved(env);
    }

    pub(super) fn refuse_expired_element(
        &mut self,
        name: &str,
        info: &VarInfo,
        f: &FnDef,
        span: Span,
    ) -> bool {
        let Some(Move {
            line,
            invalidated_by: Some(change),
            ..
        }) = self.moves.moved.get(&info.binding_id)
        else {
            return false;
        };
        self.error(
            "DROP_EXPIRED_BORROW",
            &f.name,
            span,
            format!("cannot use '{name}' because `{change}` on line {line} may have dropped its borrowed element"),
            vec![format!("read the data you need from '{name}' before the change, or borrow the element again afterward")],
        );
        true
    }

    pub(super) fn end_method_borrows(
        &mut self,
        name: &str,
        ty: &TypeExpr,
        method: &str,
        span: Span,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        if matches!(method, "set" | "remove" | "clear") && self.is_container_ty(ty) {
            self.end_element_borrows(name, &format!(".{method}"), span, env);
        }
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
        (root, how): (Option<&str>, How),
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
                    self.note_whole((name, info), how, span);
                }
            }
            None => match self.copied_element(part, ty, env) {
                Some(element) => self.refuse_copy_change(part, element, &f.name, span),
                None => {
                    self.check_borrowed_change(part, ty, f, env, span);
                    self.note_part_change(part, env, span);
                }
            },
        }
    }

    /// The element that `part` is or is in, if a change of `part`, which has the type `ty`, may not
    /// reach it. A container only gives a copy of a number or a struct in it.
    fn copied_element<'e>(
        &self,
        part: &'e Expr,
        ty: &TypeExpr,
        env: &BTreeMap<String, VarInfo>,
    ) -> Option<&'e Expr> {
        let is_copied = match self.resolve_alias(ty) {
            TypeExpr::Secret(_, ty) | TypeExpr::Tainted(ty) => {
                return self.copied_element(part, ty, env)
            }
            TypeExpr::Named(name) => {
                self.structs.contains_key(name) || self.typestates.contains_key(name)
            }
            _ => true,
        };
        self.element(part, env).filter(|_| is_copied)
    }

    /// The element of a container in a variable, or the column in a row of a table, that `part` is or
    /// is in.
    fn element<'e>(&self, part: &'e Expr, env: &BTreeMap<String, VarInfo>) -> Option<&'e Expr> {
        let part = Self::peel_transparent_expr(part);
        let (container, method) = match part {
            Expr::TableIndex { table, .. } => return env.contains_key(table).then_some(part),
            Expr::FieldAccess { expr, .. } => {
                let is_row = matches!(&**expr, Expr::TableIndex { table, .. }
                    if !env.contains_key(table) && self.tables.contains_key(table));
                return if is_row {
                    Some(part)
                } else {
                    self.element(expr, env)
                };
            }
            Expr::MethodCall {
                receiver, method, ..
            } => (env.get(receiver)?.ty.clone(), method),
            Expr::MethodCallExpr {
                receiver, method, ..
            } => (self.place_ty(receiver, env)?, method),
            _ => return None,
        };
        self.gives_element(Some(&container), method).then_some(part)
    }

    pub(super) fn note_mut_argument(
        &mut self,
        callee: &FnDef,
        param: &Param,
        arg: &CallArg,
        ty: &TypeExpr,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        if matches!(&arg.expr, Expr::TableIndex { table, .. }
            if env.get(table).is_some_and(|v| crate::verify::expr_ty::owns_vector_rows(&v.ty)))
        {
            // The drop pass gives this row a slot and stores its final value.
            return;
        }
        let part = Self::peel_transparent_expr(&arg.expr);
        if let Expr::Var(name, _) = part {
            if env
                .get(name)
                .is_some_and(|v| self.params.contains(&v.binding_id))
            {
                self.replacements
                    .forwarded
                    .entry(parameter(callee, &param.name))
                    .or_default()
                    .push(parameter(f, name));
            }
        } else if let Some(element) = self.element(part, env) {
            if self.copied_element(part, ty, env).is_none() {
                self.replacements.elements.push((
                    parameter(callee, &param.name),
                    part.clone(),
                    element.clone(),
                    f.name.clone(),
                    arg.span,
                ));
            }
        }
    }

    // Follow resolved parameter bindings after all bodies, including recursive calls, are checked.
    pub(super) fn check_replacements(&mut self) {
        let Replacements {
            mut assigned,
            mut forwarded,
            elements,
        } = std::mem::take(&mut self.replacements);
        let mut pending: Vec<_> = assigned.iter().cloned().collect();
        while let Some(param) = pending.pop() {
            for caller in forwarded.remove(&param).unwrap_or_default() {
                if assigned.insert(caller.clone()) {
                    pending.push(caller);
                }
            }
        }
        for (param, part, element, caller, span) in elements {
            if assigned.contains(&param) {
                self.refuse_copy_change(&part, &element, &caller, span);
            }
        }
    }

    fn refuse_copy_change(&mut self, part: &Expr, element: &Expr, caller: &str, span: Span) {
        let place = fmt::format_expr(element);
        let mut advice = "take the element out, change it and store it".to_string();
        let store = match element {
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if method == "get" && args.len() == 1 => {
                let key = fmt::format_expr(&args[0].expr);
                Some(format!("{receiver}.set({key}, element)"))
            }
            Expr::TableIndex { .. } | Expr::FieldAccess { .. } => {
                Some(format!("{place} = element"))
            }
            _ => None,
        };
        if let Some(store) = store {
            advice += &format!(": `let mut element = {place}; ..; {store};`");
        }
        self.error(
            "CHANGE_OF_COPY",
            caller,
            span,
            format!(
                "this changes a copy of '{}', so the change can be lost",
                fmt::format_expr(part)
            ),
            vec![advice],
        );
    }
}
