//! Who owns a value. Each place that moves, stores, returns or sends one asks here, so the same
//! value has the same owner everywhere.
use super::lending::Root;
use super::*;
use crate::verify::expr_ty::container_elem_ty;

/// Who has the value of an expression whose parts are checked.
#[derive(Clone, Copy)]
pub(super) enum Owner<'e> {
    /// Nobody: the value is new.
    Nobody,
    Variable(&'e str, Span),
    /// The struct or the variant that it is a field of.
    Struct,
    Container,
}

/// Where a value goes, in the words of a message.
#[derive(Clone, Copy)]
pub(super) enum Goes<'a> {
    /// To another owner in the same function: "into 'S.v'".
    To(&'a str),
    /// To the code around a function, a block or a closure: "from 'f'".
    Out(&'a str),
}

/// A receiver or an argument, at the time when it has its value.
pub(super) struct Operand {
    /// The variable that the program names here.
    name: Option<String>,
    mode: ParamMode,
    span: Span,
    /// The variables that it shares its storage with, and whether each of them was gone.
    roots: Vec<(Root, bool)>,
    /// The variable that borrows an element without a name for the call, and how to call it.
    temporary: Option<(usize, String)>,
}

impl Checker<'_> {
    pub(super) fn owner<'e>(&self, value: &'e Expr, env: &BTreeMap<String, VarInfo>) -> Owner<'e> {
        let element = |is_element: bool| match is_element {
            true => Owner::Container,
            false => Owner::Nobody,
        };
        let value = Self::peel_transparent_expr(value);
        if value.taken().is_some() {
            return Owner::Nobody;
        }
        match value {
            Expr::Var(name, span) => Owner::Variable(name, *span),
            Expr::FieldAccess { .. } => Owner::Struct,
            Expr::TableIndex { .. } => Owner::Container,
            Expr::MethodCall {
                receiver, method, ..
            } => element(env.get(receiver).is_some_and(|info| {
                let ty = (!info.guessed).then_some(&info.ty);
                self.gives_element(ty, method)
            })),
            Expr::MethodCallExpr {
                receiver, method, ..
            } => element(self.gives_element(self.place_ty(receiver, env).as_ref(), method)),
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => element(self.block_may_borrow(then_blk) || self.block_may_borrow(else_blk)),
            Expr::TierRpc { body, .. } => element(self.block_may_borrow(body)),
            Expr::Match { arms, .. } => {
                element(arms.iter().any(|arm| self.tail_may_borrow(&arm.body)))
            }
            Expr::Handle { body, .. } | Expr::Old(body, _) => self.owner(body, env),
            Expr::Comptime { .. }
            | Expr::Declassify { .. }
            | Expr::Sanitize { .. }
            | Expr::Call { .. }
            | Expr::Try { .. }
            | Expr::StructLit { .. }
            | Expr::VariantLit { .. }
            | Expr::VecLit { .. }
            | Expr::Closure { .. }
            | Expr::FormatStr { .. }
            | Expr::Unary { .. }
            | Expr::Binary { .. }
            | Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(..)
            | Expr::Hole { .. } => Owner::Nobody,
        }
    }

    /// Whether another value can own what `value` gives.
    pub(super) fn is_borrowed(&self, value: &Expr, env: &BTreeMap<String, VarInfo>) -> bool {
        match self.owner(value, env) {
            Owner::Nobody => false,
            Owner::Variable(name, _) => env.get(name).is_some_and(|info| !self.is_owned(info)),
            Owner::Struct | Owner::Container => true,
        }
    }

    /// Whether `value` reads something that another one owns, on each path. A branch of an `if` or a
    /// `match` can also give a new value.
    pub(super) fn is_only_borrowed(&self, value: &Expr, env: &BTreeMap<String, VarInfo>) -> bool {
        let is_read = matches!(
            Self::peel_transparent_expr(value),
            Expr::Var(..)
                | Expr::FieldAccess { .. }
                | Expr::TableIndex { .. }
                | Expr::MethodCall { .. }
                | Expr::MethodCallExpr { .. }
        );
        is_read && self.is_borrowed(value, env)
    }

    /// Whether the variable owns its value here. What it got last decides, not only its `let`.
    pub(super) fn is_owned(&self, var: &VarInfo) -> bool {
        var.owned && !self.moves.borrowed.contains(&var.binding_id)
    }

    /// Notes what the value of a block or of an arm is, and whether it `is_borrowed`. Its variables,
    /// those from `first` on, are gone when the expression around it asks.
    pub(super) fn note_tail(
        &mut self,
        tail: &Expr,
        is_borrowed: bool,
        first: usize,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let held = self.held_after(tail, first, env);
        let noted = Tail { is_borrowed, held };
        self.tails.insert(tail.span().place(), noted);
    }

    fn tail_may_borrow(&self, tail: &Expr) -> bool {
        let noted = self.tails.get(&tail.span().place());
        !Self::expr_always_terminates(tail) && noted.is_none_or(|tail| tail.is_borrowed)
    }

    fn block_may_borrow(&self, block: &Block) -> bool {
        let tail = block.tail.as_deref();
        !block_always_terminates(block) && tail.is_some_and(|tail| self.tail_may_borrow(tail))
    }

    /// The variable that a pattern makes for the matched value, or for a part of it. The value keeps
    /// its owner.
    pub(super) fn new_part(&mut self, ty: TypeExpr) -> VarInfo {
        let owned = !self.is_owned_heap_handle_ty(&ty);
        self.new_var(ty, false, false, owned)
    }

    /// Checks that `value`, which has the type `ty`, can have the new `name`. A name for a borrowed
    /// value only borrows it, but the parts of a struct are dropped with the struct.
    pub(super) fn check_named(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        name: &str,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let owner = self.owner(value, env);
        if self.type_needs_drop(ty)
            && (env.contains_key(name) || matches!(owner, Owner::Variable(..) | Owner::Struct))
        {
            self.error(
                "DROP_ALIAS",
                &f.name,
                value.span(),
                "a Drop value needs a fresh owner; transfer it via take".into(),
                vec![],
            );
        } else if matches!(owner, Owner::Struct) {
            self.check_gives(value, ty, Goes::To(&format!("into '{name}'")), f, env);
        }
    }

    /// Refuses `name`, which is `mutable` or not, as a second name for the container in a variable: a
    /// change through one of them would reach the other. A channel is shared on purpose.
    pub(super) fn check_alias(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        (name, mutable): (&str, bool),
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let Owner::Variable(source, span) = self.owner(value, env) else {
            if mutable && self.is_borrowed(value, env) {
                self.check_second_owner(value, ty, name, f, env);
            }
            return;
        };
        let Some(info) = env.get(source) else {
            return;
        };
        // `taint(v)` and the like cannot hold a `take`.
        let movable = matches!(value, Expr::Var(..));
        let [held, ty] = [&info.ty, ty].map(|ty| self.resolve_alias(ty));
        let (plain, has_label) = match ty {
            TypeExpr::Secret(_, plain) | TypeExpr::Tainted(plain) => (plain.as_ref().clone(), true),
            _ => (ty.clone(), false),
        };
        // A value with a label has no `clone`.
        let copied = match (held, has_label) {
            (TypeExpr::Secret(..) | TypeExpr::Tainted(_), true) => None,
            (TypeExpr::Secret(..) | TypeExpr::Tainted(_), false) => Some(fmt::format_expr(value)),
            _ => Some(source.to_string()),
        };
        let place = (source, span, movable);
        self.check_second_name(place, copied, &plain, (name, mutable), f, env);
    }

    /// Refuses the mutable `name` for `value`, which another value has, if a container is in it. One
    /// that cannot change only reads what is there.
    fn check_second_owner(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        name: &str,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let plain = match self.resolve_alias(ty) {
            TypeExpr::Secret(_, plain) | TypeExpr::Tainted(plain) => plain.as_ref(),
            plain => plain,
        };
        // `values` gives a new vector, but not new elements.
        let is_list = matches!(Self::peel_transparent_expr(value),
            Expr::MethodCall { method, .. } | Expr::MethodCallExpr { method, .. } if method == "values");
        let shared = match is_list {
            true => container_elem_ty(plain).unwrap_or_else(|| plain.clone()),
            false => plain.clone(),
        };
        let is_container = |part: &TypeExpr| {
            matches!(self.resolve_alias(part), TypeExpr::Named(n)
                if parse_channel_elem_ty(n).is_none() && crate::opt::drop_pass::is_container(n))
        };
        // A block of another tier never gives what it only borrows.
        let is_sent = matches!(Self::peel_transparent_expr(value), Expr::TierRpc { .. });
        if is_sent || !self.types.has_part(&shared, &is_container) {
            return;
        }
        let source = match Self::peel_transparent_expr(value) {
            Expr::IfExpr { .. } | Expr::Match { .. } => None,
            place => Some(self.element_source(place, env)),
        };
        let place = match &source {
            Some(source) => format!("`{source}`"),
            None => "the place that this value is from".into(),
        };
        let message = format!(
            "the mutable '{name}' and {place} would share a container, so a change of one would also change the other"
        );
        let advice = match (self.types.can_clone(ty), &source) {
            (true, Some(source)) => format!("copy it with `{source}.clone()`"),
            (true, None) => "copy it with `.clone()` in each branch that reads it".into(),
            (false, _) => format!(
                "change it where it is, for example by a `mut` argument, or use `let {name}` to only read it"
            ),
        };
        self.error(
            "CONTAINER_ALIAS",
            &f.name,
            value.span(),
            message,
            vec![advice],
        );
    }

    /// `copied` is the expression that has a `clone`.
    fn check_second_name(
        &mut self,
        (source, span, movable): (&str, Span, bool),
        copied: Option<String>,
        ty: &TypeExpr,
        (name, mutable): (&str, bool),
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let (TypeExpr::Named(container), Some(info)) = (self.resolve_alias(ty), env.get(source))
        else {
            return;
        };
        let kind = container.split('<').next().unwrap_or(container);
        // `let v = v;` hides the old name, but only up to the end of its block. The owner of a
        // borrowed value stays, so the new name also borrows it and cannot be mutable.
        let is_local = info.binding_id >= self.block_from;
        let is_gone = source == name
            && match self.is_owned(info) {
                true => is_local || self.block_depth == 1,
                false => is_local && !mutable,
            };
        if !matches!(kind, "Vec" | "Map" | "StrBuf") || is_gone {
            return;
        }
        let message = if source == name && is_local {
            format!(
                "'{name}' only borrows this {kind}, so a change of the new '{name}' would also change the value that it is from"
            )
        } else if source == name {
            format!(
                "the new '{name}' and the one outside of this block would be two names of one {kind}, so a change of one would also change the other"
            )
        } else {
            format!(
                "'{name}' and '{source}' would be two names of one {kind}, so a change of one would also change the other"
            )
        };
        let at_end = Span {
            start: span.end,
            ..span
        };
        let (advice, fix) =
            if movable && self.is_owned(info) && !is_used_after(&f.body, source, span) {
                let fix = crate::parser::QuickFix::insert(span, "take ");
                (format!("move it with `{name} = take {source}`"), Some(fix))
            } else if let Some(copied) = copied.filter(|_| self.types.can_clone(ty)) {
                // Two containers mean the same as one only if nobody changes either.
                let fix = (!mutable && !info.mutable && copied == source)
                    .then(|| crate::parser::QuickFix::insert(at_end, ".clone()"));
                let mut advice = format!("copy it with `{copied}.clone()`");
                if source == name && movable && self.is_owned(info) {
                    advice += &format!(
                        ", or move it with `take {source}` if nothing uses the old one afterwards"
                    );
                }
                (advice, fix)
            } else {
                let reason = match self.types.can_clone(ty) {
                    true => "a value with a label",
                    false => "its elements",
                };
                let advice = format!("use '{source}' itself, because {reason} cannot be copied");
                (advice, None)
            };
        self.error_with_fix("CONTAINER_ALIAS", &f.name, span, message, vec![advice], fix);
    }

    /// Checks that `value`, which has the type `ty`, can get another owner.
    pub(super) fn check_gives(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        goes: Goes<'_>,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        if !self.is_owned_heap_handle_ty(ty) {
            return;
        }
        let (code, verb, place) = match goes {
            Goes::To(place) => ("MVS_MOVE_FROM_BORROW", "move", place),
            Goes::Out(place) => ("MVS_BORROW_ESCAPE_RETURN", "return", place),
        };
        match self.owner(value, env) {
            Owner::Nobody => {}
            Owner::Variable(name, span) => {
                let borrowed = env
                    .get(name)
                    .filter(|info| !self.is_owned(info) && self.is_owned_heap_handle_ty(&info.ty));
                let Some(ty) = borrowed.map(|info| fmt::type_source(&info.ty)) else {
                    return;
                };
                let is_param = f.params.iter().any(|param| param.name == name);
                let advice = is_param.then(|| match name {
                    "self" => format!("change the receiver of '{}' to `take self`", f.name),
                    _ => format!(
                        "change parameter '{name}' of '{}' to `take {name}: {ty}`",
                        f.name
                    ),
                });
                self.error(
                    code,
                    &f.name,
                    span,
                    format!("cannot {verb} borrowed value '{name}' ({ty}) {place}"),
                    advice.into_iter().collect(),
                );
            }
            Owner::Struct => self.error(
                "DROP_ALIAS",
                &f.name,
                value.span(),
                format!("cannot {verb} an owned field out of its enclosing struct {place}"),
                vec![],
            ),
            Owner::Container => self.error(
                code,
                &f.name,
                value.span(),
                format!(
                    "cannot {verb} borrowed container element ({}) {place}",
                    fmt::type_source(ty)
                ),
                vec![],
            ),
        }
    }

    /// Gives `value`, which has the type `ty`, to another owner.
    pub(super) fn take_value(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        goes: Goes<'_>,
        f: &FnDef,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        if !self.is_owned_heap_handle_ty(ty) {
            return;
        }
        self.take_operand(value, ty, goes, f, env);
    }

    /// Refuses a `match` that moves a field out of the variable it looks at, when its value goes to
    /// another owner without a name of its own: the variable would still drop the field.
    fn check_field_is_named(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        goes: Goes<'_>,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let Goes::To(place) = goes else {
            return;
        };
        let moves_field = match Self::peel_transparent_expr(value) {
            Expr::Match {
                scrutinee, arms, ..
            } => {
                matches!(self.owner(scrutinee, env), Owner::Variable(..))
                    && arms.iter().any(Self::moves_out_of_variant)
            }
            _ => false,
        };
        if moves_field && self.is_owned_heap_handle_ty(ty) {
            self.error(
                "MVS_MOVE_FROM_BORROW",
                &f.name,
                value.span(),
                format!("cannot move a field out of a `match` {place}"),
                vec!["give the value of the `match` a name with `let`, and move that".into()],
            );
        }
    }

    /// Moves `value`, which has the type `ty`, because the program writes `take` for it. That also
    /// ends a variable that owns no memory.
    pub(super) fn take_operand(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        goes: Goes<'_>,
        f: &FnDef,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        self.check_gives(value, ty, goes, f, env);
        self.check_field_is_named(value, ty, goes, f, env);
        if let Owner::Variable(name, span) = self.owner(value, env) {
            self.mark_var_moved(env, name, span);
        }
    }

    /// Checks the block `blk` for its value, which goes to the code around it.
    pub(super) fn check_value_block(
        &mut self,
        blk: &Block,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        expected: Option<&TypeExpr>,
    ) -> TypeExpr {
        let first = self.next_binding_id;
        let ty = self.check_block(blk, f, active_tier, env, expected);
        if let Some(tail) = &blk.tail {
            self.leave_branch(tail, &ty, "from this block", f, env);
            self.check_outlives_block(tail, &ty, first, f, env);
            self.check_closure_outlives(tail, &ty, (first, None), f, env);
        }
        ty
    }

    /// Whether `ty` is a closure or has one in it. A field cannot have the type of a closure, so the
    /// name of a type shows each one.
    fn holds_closure(ty: &TypeExpr) -> bool {
        closure_sig(ty).is_some() || ty.display().contains("__Closure<")
    }

    /// Refuses a closure in `value` if it can use a resource that ends with the code around `value`.
    /// That code is a block, which owns its variables from `first` on, or an arm of the `match` of
    /// `matched`.
    pub(super) fn check_closure_outlives(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        (first, matched): (usize, Option<&Expr>),
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        // A pattern only names a part of the matched value, which ends with the `match` if it is new.
        let is_new = matched.is_some_and(|value| matches!(self.owner(value, env), Owner::Nobody));
        if !Self::holds_closure(ty) || (matched.is_some() && !is_new) {
            return;
        }
        let (place, advice) = match matched {
            Some(_) => (
                "match arm",
                "give the matched value a name before the `match`",
            ),
            None => ("block", "declare it before the block"),
        };
        let mut names = BTreeSet::new();
        collect_free_vars_expr(value, &BTreeSet::new(), &mut names);
        let used = names.iter().filter_map(|name| {
            let name = name.strip_prefix("fn:").unwrap_or(name);
            env.get_key_value(name)
        });
        let mut left: Vec<_> = used
            .map(|(name, info)| (name.clone(), info.clone()))
            .collect();
        while let Some((name, info)) = left.pop() {
            if info.binding_id < first {
                continue;
            }
            if let Some(code) = self.closure_code.get(&info.binding_id) {
                let inner = code.env.iter();
                left.extend(inner.map(|(name, info)| (name.clone(), info.clone())));
            } else if Self::holds_closure(&info.ty) {
                // One of several closures: it can use each resource of the block.
                let others = env.iter().filter(|(_, other)| {
                    !Self::holds_closure(&other.ty)
                        && !self.moves.moved.contains_key(&other.binding_id)
                });
                left.extend(others.map(|(name, info)| (name.clone(), info.clone())));
            } else if (is_new || self.is_owned(&info)) && self.reaches_resource(&info.ty) {
                self.error(
                    "MVS_BORROW_ESCAPE_RETURN",
                    &f.name,
                    value.span(),
                    format!(
                        "cannot give a closure that can use '{name}' from this {place}, where '{name}' ends"
                    ),
                    vec![advice.into()],
                );
                break;
            }
        }
    }

    /// Refuses the element `value` of a container that ends with the block. The variables from
    /// `first` on belong to the block.
    fn check_outlives_block(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        first: usize,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let is_element = matches!(self.owner(value, env), Owner::Container);
        if !is_element || !self.is_owned_heap_handle_ty(ty) {
            return;
        }
        let ends = |root: &Root| {
            let owned = env.get(&root.name).is_some_and(|info| self.is_owned(info));
            let outlives = |var: usize| var < first && !self.moves.moved.contains_key(&var);
            root.var >= first && owned && !self.moves.shared.others(root.var).any(outlives)
        };
        if let Some(root) = self.roots(value, env).iter().find(|root| ends(root)) {
            let name = &root.name;
            self.error(
                "MVS_BORROW_ESCAPE_RETURN",
                &f.name,
                value.span(),
                format!("cannot give an element of '{name}' from this block, where '{name}' ends"),
                vec![format!(
                    "declare '{name}' before the block, or give a new value"
                )],
            );
        }
    }

    /// Gives `value`, which has the type `ty`, to the code around a branch. An element stays in its
    /// container, so that code only borrows it.
    pub(super) fn leave_branch(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        from: &str,
        f: &FnDef,
        env: &mut BTreeMap<String, VarInfo>,
    ) {
        if !matches!(self.owner(value, env), Owner::Container) {
            self.take_value(value, ty, Goes::Out(from), f, env);
        }
    }

    pub(super) fn operand(
        &mut self,
        value: &Expr,
        ty: &TypeExpr,
        mode: ParamMode,
        env: &BTreeMap<String, VarInfo>,
    ) -> Operand {
        let mut operand = self.operand_roots(value, ty, mode, env);
        // An unnamed element needs the same loan as a let binding until the
        // remaining operands have been evaluated.
        if !matches!(value, Expr::Var(..))
            && self.is_borrowed(value, env)
            && self.borrows_resource(ty)
        {
            let held = self.held(value, env);
            if !held.is_empty() {
                let id = self.new_var(ty.clone(), false, false, false).binding_id;
                self.lend_temporary(id, held);
                operand.temporary = Some((id, self.element_source(value, env)));
            }
        }
        operand
    }

    /// The source of `value`, with `v[i]` for a checked read of an element, which is a `get` here.
    fn element_source(&self, value: &Expr, env: &BTreeMap<String, VarInfo>) -> String {
        let (owner, args) = match value {
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if method == "get" => (receiver.clone(), args),
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } if method == "get" => (self.element_source(receiver, env), args),
            _ => return fmt::format_expr(value),
        };
        match args.as_slice() {
            [key] if matches!(self.owner(value, env), Owner::Container) => {
                format!("{owner}[{}]", fmt::format_expr(&key.expr))
            }
            _ => fmt::format_expr(value),
        }
    }

    pub(super) fn operand_roots(
        &self,
        value: &Expr,
        ty: &TypeExpr,
        mode: ParamMode,
        env: &BTreeMap<String, VarInfo>,
    ) -> Operand {
        let roots = match self.shares_storage(ty) || self.is_linear_type(ty) {
            true => self.roots(value, env),
            false => Vec::new(),
        };
        let was_gone = |root: Root| {
            let gone = self.is_gone(root.var);
            (root, gone)
        };
        Operand {
            name: expr_root_var(value),
            mode,
            span: value.span(),
            roots: roots.into_iter().map(was_gone).collect(),
            temporary: None,
        }
    }

    /// A callback that does what `facts` say, as an operand. It reads its containers while the call
    /// runs. Whether one of them was moved before is checked for the closure.
    pub(super) fn callback_operand(facts: &ClosureFacts, span: Span) -> Operand {
        let roots = Self::containers(&facts.used).into_iter();
        Operand {
            name: None,
            mode: ParamMode::Read,
            span,
            roots: roots.map(|root| (root, true)).collect(),
            temporary: None,
        }
    }

    /// The operand `arg`, which has the type `ty`, of a call that only reads its arguments. The
    /// program can still write `take` for it.
    pub(super) fn lend_operand(
        &mut self,
        arg: &CallArg,
        ty: &TypeExpr,
        f: &FnDef,
        env: &mut BTreeMap<String, VarInfo>,
    ) -> Operand {
        if arg.mode == ParamMode::Take {
            self.take_operand(&arg.expr, ty, Goes::To("via `take`"), f, env);
        }
        self.operand(&arg.expr, ty, arg.mode, env)
    }

    /// Whether the value of the variable `var` was moved, or can have ended with its container.
    fn is_gone(&self, var: usize) -> bool {
        self.moves.moved.contains_key(&var) || self.moves.loans.is_expired(var)
    }

    /// Notes what the code around `e` has moved so far, for the blocks in `e`. Returns the former
    /// notes, which hold again after `e`.
    pub(super) fn enter_blocks(&mut self, e: &Expr) -> BTreeSet<usize> {
        let around = self.in_transit.clone();
        if let Expr::IfExpr { .. }
        | Expr::Match { .. }
        | Expr::Handle { .. }
        | Expr::TierRpc { .. } = e
        {
            let moved = self.changes.iter().skip(self.changes_before);
            let gone = &self.moves.moved;
            let moved = moved.filter(|(var, moved)| *moved && gone.contains_key(var));
            self.in_transit.extend(moved.map(|(var, _)| *var));
        }
        around
    }

    /// Refuses a new value for the variable `var`, called `name`, while its old one is on the way to
    /// where the program moves it, as in `f(take v, if c { v = []; 1 } else { 2 })`.
    pub(super) fn check_not_in_transit(&mut self, name: &str, var: usize, f: &FnDef, span: Span) {
        if self.in_transit.contains(&var) {
            self.error(
                "MVS_ALIASING_VIOLATION",
                &f.name,
                span,
                format!("'{name}' gets a new value here, but an earlier part of the same expression moves the old one"),
                vec![format!(
                    "assign to '{name}' in a statement after the one that moves it"
                )],
            );
        }
    }

    /// Refuses a call whose `operands` lose what they hold while the call gets its other operands.
    pub(super) fn check_operands_stay(&mut self, operands: &[Operand], f: &FnDef) {
        for operand in operands {
            if let Some((id, name)) = &operand.temporary {
                let expired = self.refuse_expired_element(name, *id, f, operand.span);
                self.moves.loans.remove(*id);
                if expired {
                    continue;
                }
            }
            let mut roots = operand.roots.iter();
            let lost = roots.find(|(root, was_gone)| !was_gone && self.is_gone(root.var));
            if let Some((root, _)) = lost {
                let name = &root.name;
                if self.refuse_expired_element(name, root.var, f, operand.span) {
                    continue;
                }
                self.error(
                    "MVS_ALIASING_VIOLATION",
                    &f.name,
                    operand.span,
                    format!("'{name}' is used here, but a later part of the same call moves it"),
                    vec![format!("move '{name}' in a statement after this one")],
                );
            }
        }
    }

    /// Refuses a call of `callee` that lends the same value twice, once to be changed.
    pub(super) fn check_operands_overlap(
        &mut self,
        callee: &str,
        receiver: Option<&Operand>,
        args: &[Operand],
        f: &FnDef,
    ) {
        for (nth, arg) in args.iter().enumerate() {
            let is_changed =
                |other: &&Operand| other.mode == ParamMode::Mut || arg.mode == ParamMode::Mut;
            let mut others = args[..nth].iter().filter(is_changed);
            let by_name = |other: &Operand| other.name.is_some() && other.name == arg.name;
            let same = others
                .find_map(|other| match by_name(other) {
                    true => arg.name.clone(),
                    false => self.common_root(other, arg),
                })
                .or_else(|| self.common_root(receiver.filter(is_changed)?, arg));
            if let Some(name) = same {
                self.error(
                    "MVS_ALIASING_VIOLATION",
                    &f.name,
                    arg.span,
                    format!(
                        "mutable aliasing violation: '{name}' is borrowed both mutably and immutably in call to '{callee}'"
                    ),
                    vec!["pass a copy, or a value from before the call".into()],
                );
            }
        }
    }

    /// Refuses an argument that changes a variable which an argument before it lends as `mut`, as in
    /// `add(mut n, inc(mut n))`: the function would get the value from before or after the change.
    /// `changed` are the variables that the value of each argument changes.
    pub(super) fn check_lent_unchanged(
        &mut self,
        callee: &str,
        args: &[CallArg],
        changed: &[Vec<usize>],
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        for (nth, arg) in args.iter().enumerate() {
            let lent = args[..nth].iter().filter(|arg| arg.mode == ParamMode::Mut);
            let mut names = lent.filter_map(|arg| expr_root_var(&arg.expr));
            let same = names.find(|name| {
                let var = env.get(name).map(|info| info.binding_id);
                var.is_some_and(|var| changed[nth].contains(&var))
            });
            if let Some(name) = same {
                self.error(
                    "MVS_ALIASING_VIOLATION",
                    &f.name,
                    arg.span,
                    format!(
                        "this argument changes '{name}', which an argument before it passes as `mut` in the same call to '{callee}'"
                    ),
                    vec!["give this argument a name with `let` before the call".into()],
                );
            }
        }
    }

    fn common_root(&self, a: &Operand, b: &Operand) -> Option<String> {
        let mut roots = b.roots.iter();
        let same = roots.find(|(root, _)| {
            let shared: BTreeSet<_> = self.moves.shared.others(root.var).collect();
            let mut others = a.roots.iter().map(|(other, _)| other.var);
            others.any(|other| other == root.var || shared.contains(&other))
        });
        same.map(|(root, _)| root.name.clone())
    }

    /// Whether the call of `method` on a value of type `ty` moves the value.
    pub(super) fn takes_self(&self, ty: &TypeExpr, method: &str) -> bool {
        let (TypeExpr::Named(owner) | TypeExpr::Typestate(owner, _)) = self.resolve_alias(ty)
        else {
            return false;
        };
        let callee = self.impl_methods.get(&(owner.clone(), method.to_string()));
        let receiver = callee.and_then(|callee| callee.params.first());
        receiver.is_some_and(|param| param.name == "self" && param.mode == ParamMode::Take)
    }
}

/// Whether `body` can read the variable `name` again after the place `at`: further down, or in the
/// next round of a loop that does not make the variable.
fn is_used_after(body: &Block, name: &str, at: Span) -> bool {
    use crate::opt::walk::{Part, each_expr, expr_parts, stmt_parts};
    /// Whether the variable at the place `at` outlives a round of a loop around it, if it is here.
    fn outlives_round(part: Part<'_>, name: &str, at: Span, looped: bool) -> Option<bool> {
        let mut found = None;
        match part {
            Part::Expr(Expr::Var(_, span)) if *span == at => found = Some(looped),
            Part::Expr(e) => expr_parts(e, &mut |inner| {
                found = found.or_else(|| outlives_round(inner, name, at, looped));
            }),
            Part::Block(block) => {
                let makes =
                    |stmt: &Stmt| matches!(stmt, Stmt::Let { name: made, .. } if made == name);
                let looped = looped && !block.stmts.iter().any(makes);
                for stmt in &mut block.stmts {
                    let is_loop = matches!(
                        stmt,
                        Stmt::While { .. }
                            | Stmt::ForRange { .. }
                            | Stmt::ForIn { .. }
                            | Stmt::ParFor { .. }
                    );
                    stmt_parts(stmt, &mut |inner| {
                        let again = looped || is_loop && matches!(inner, Part::Block(_));
                        found = found.or_else(|| outlives_round(inner, name, at, again));
                    });
                }
                if let Some(tail) = &mut block.tail {
                    found = found.or_else(|| outlives_round(Part::Expr(tail), name, at, looped));
                }
            }
        }
        found
    }
    let mut body = body.clone();
    let mut used = outlives_round(Part::Block(&mut body), name, at, false) == Some(true);
    each_expr(&mut body, &mut |e| {
        used |= match e {
            Expr::Var(read, span) => read == name && span.start > at.start,
            Expr::MethodCall { receiver, span, .. } => receiver == name && span.start > at.start,
            _ => false,
        };
        true
    });
    used
}
