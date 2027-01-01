use super::*;

mod calls;
mod handlers;
mod literals;
mod methods;
mod tables;
use super::maps::KeyUse;
use crate::opt::generic_types::unlabelled;
use crate::opt::shorthand::{NoValue, literal_count, signed_value};
use crate::verify::expr_ty::{TryKind, container_elem_ty, container_method_ty, vec_elem_ty};

// A closure parameter starts out with a guessed u64 type. Resolving its call to a
// global here would bake in a different target from the one at the call site.
fn hides_function(var: &VarInfo) -> bool {
    var.guessed || closure_sig(&var.ty).is_some()
}

fn function_advice(name: &str) -> Vec<String> {
    habits::function(name).map(Into::into).into_iter().collect()
}

impl Checker<'_> {
    fn check_builtin_name(
        &mut self,
        name: &str,
        span: Span,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        if env.get(name).is_some_and(hides_function) {
            self.error(
                "BUILTIN_SHADOW",
                &f.name,
                span,
                format!("'{name}' calls a built-in instead of the local binding"),
                vec![format!("rename the local binding '{name}'")],
            );
        }
    }

    fn check_read_args(&mut self, name: &str, args: &[CallArg], f: &FnDef) {
        for arg in args {
            let mode = match arg.mode {
                ParamMode::Read => continue,
                ParamMode::Mut => "mut",
                ParamMode::Take => "take",
            };
            self.error(
                "INVALID_ARGUMENT_MODE",
                &f.name,
                arg.span,
                format!("'{name}' only reads its arguments and cannot accept `{mode}`"),
                vec![format!("remove `{mode}` from this argument")],
            );
        }
    }

    /// Refuses a value that has a secret in itself where everyone can see it. `goes` says how it
    /// gets there.
    fn refuse_secret(&mut self, ty: &TypeExpr, goes: &str, f: &FnDef, span: Span) -> bool {
        let leaks = self.types.has_secret(ty);
        if leaks {
            let message = format!("a Secret value ({}) cannot go {goes}", ty.display());
            let advice = vec![methods::DECLASSIFY.into()];
            self.error("INFO_FLOW_SECRET_LEAK", &f.name, span, message, advice);
        }
        leaks
    }

    /// The name of the enum `ty` without its type arguments.
    fn enum_base<'t>(&self, ty: &'t TypeExpr) -> Option<&'t str> {
        self.enum_of(ty)?.split(['<', '$']).next()
    }

    /// How to get the value in `found`, which stands where the program needs the value itself.
    pub(super) fn take_out_advice(
        &self,
        found: &TypeExpr,
        expected: Option<&TypeExpr>,
    ) -> Option<String> {
        let found = self.resolve_alias(found);
        let name = self.enum_base(found)?;
        let nothing = match name {
            "Option" => "`None`",
            "Result" => "an error",
            _ => return None,
        };
        let expected = expected.and_then(|ty| self.enum_base(self.resolve_alias(ty)));
        (expected != Some(name)).then(|| {
            format!(
                "a value of type `{}` can be {nothing}: give a default with `.unwrap_or(..)`, \
                 or use `match`",
                found.display()
            )
        })
    }

    /// Refuses to write a value of type `ty`, if such a value has no text.
    fn refuse_no_text(&mut self, ty: &TypeExpr, f: &FnDef, span: Span) {
        let plain = unlabelled(self.resolve_alias(ty));
        let plain = self.resolve_alias(&plain);
        // The copies of a generic function show whether its `T` has a text.
        let is_param = matches!(plain, TypeExpr::Named(n) if self.active_type_params.contains(n));
        // An expression with an error has the type `unit`.
        let is_reported = plain == &TypeExpr::Unit && !self.diagnostics.is_empty();
        if plain.has_text() || is_param || is_reported {
            return;
        }
        let advice = match self.enum_base(plain) {
            Some("Option" | "Result") => {
                "write the value in it: give a default with `.unwrap_or(..)`, or use `match`"
            }
            Some(_) => "use `match` to choose the text of each variant",
            None => "write its parts, which are numbers, `bool` or `str`",
        };
        let what = match plain {
            TypeExpr::Typestate(name, _) => format!("a value of type `{name}`"),
            _ if closure_sig(plain).is_some() => "a closure".into(),
            _ => format!("a value of type `{}`", plain.display()),
        };
        let message = format!("{what} has no text");
        self.error("NO_TEXT", &f.name, span, message, vec![advice.into()]);
    }

    /// How to get a value without a label from one of type `ty`.
    pub(super) fn unlabel_advice(&self, ty: &TypeExpr) -> Vec<String> {
        match self.resolve_alias(ty) {
            TypeExpr::Secret(..) => vec![methods::DECLASSIFY.into()],
            TypeExpr::Tainted(_) => vec![methods::SANITIZE.into()],
            _ => vec![],
        }
    }

    /// What `method` of `container` returns for arguments of the types `gets`.
    pub(super) fn container_method_ty(
        &mut self,
        (container, gets): (&str, &[TypeExpr]),
        method: &str,
        sym: &str,
        span: Span,
    ) -> TypeExpr {
        if method == "values"
            && let Some((_, elem)) = parse_map_kv_tys(container)
            && self.contains_resource(&elem)
        {
            self.error(
                "DROP_IN_VEC",
                sym,
                span,
                format!(
                    "a snapshot cannot share a {} with a custom drop",
                    elem.display()
                ),
                vec!["read the values with `[]`".into()],
            );
        }
        if method == "pop" && !self.types.can_clone(&TypeExpr::Named(container.into())) {
            return self.unknown_method(container, method, sym, span);
        }
        match self
            .types
            .instance_op(container, method)
            .map(|op| op.result(container))
        {
            None => self.unknown_method(container, method, sym, span),
            // What a contract says does not get into the program.
            Some(ret) if self.in_contract => ret,
            Some(ret) => self.types.container_result(ret, container, method, gets),
        }
    }

    /// The error for `name`, which needs the `Option` of the library where the program has another
    /// one. `check_edit` moves it to the definition.
    pub(super) fn hidden_option(&mut self, name: &str, sym: &str, span: Span) {
        let message =
            format!("`{name}` gives an `Option` of the standard library, which is hidden");
        self.error(HIDDEN_LIBRARY_ENUM, sym, span, message, Vec::new());
    }

    pub(super) fn unknown_method(
        &mut self,
        owner: &str,
        method: &str,
        sym: &str,
        span: Span,
    ) -> TypeExpr {
        if method == "clone" && ["Vec", "Map"].contains(&owner.split('<').next().unwrap_or(owner)) {
            let message =
                format!("cannot clone {owner}: each of its elements has an owner of its own");
            let advice = "build the copy in a loop that makes each new element".into();
            self.error("CLONE_OWNED_ELEMENT", sym, span, message, vec![advice]);
            return TypeExpr::Unit;
        }
        let is_removal = method == "pop" && vec_elem_ty(owner).is_some();
        let reads = |name: &&str| {
            vec_elem_ty(owner).is_some() || *name == "get" && parse_map_kv_tys(owner).is_some()
        };
        let read = option_read(method).filter(reads);
        if let Some(name) = read.or(is_removal.then_some("pop")) {
            // `opt::generic_fns` replaces a call that is right.
            if self.types.can_clone(&TypeExpr::Named(owner.into())) {
                self.hidden_option(name, sym, span);
                return TypeExpr::Unit;
            }
            let message = format!(
                "`{name}` cannot give an element of {owner}: the `Option` would own it as well"
            );
            let advice = match name {
                "get" => "check that the element is there, and read it with `[]`",
                "find" => "look for its index in a loop, and read it with `[]`",
                _ => "read the last element with `[]`",
            };
            self.error("OPTION_OF_OWNED", sym, span, message, vec![advice.into()]);
            return TypeExpr::Unit;
        }
        let method = source_method(method);
        let checked = method.strip_suffix("_unchecked");
        let advice = match checked.filter(|name| container_method_ty(owner, name).is_some()) {
            Some(checked) => vec![format!(
                "use `{checked}`; the compiler leaves out its check where it is proved"
            )],
            None => builtins::suggest(owner, method, false),
        };
        let message = format!("{owner} has no method '{method}'");
        self.error("UNKNOWN_METHOD", sym, span, message, advice);
        TypeExpr::Unit
    }

    /// Checks that `op` can compute with values of the types `left` and `right`.
    pub(super) fn check_arithmetic(
        &mut self,
        op: &str,
        (left, right): (&TypeExpr, &TypeExpr),
        f: &FnDef,
        span: Span,
    ) -> bool {
        let [left, right] = [left, right].map(|ty| self.resolve_alias(ty));
        let computes = |ty: &TypeExpr| {
            ty.is_numeric()
                || matches!(ty, TypeExpr::Named(n) if self.active_type_params.contains(n))
        };
        if computes(left) && computes(right) {
            return true;
        }
        let (left, right) = (left.display(), right.display());
        let message =
            format!("arithmetic '{op}' requires numeric operands, found {left} and {right}");
        let joins = op.starts_with('+') && [left, right].contains(&"str".into());
        let advice = joins.then(|| habits::JOIN_TEXTS.into());
        self.error(
            "TYPE_MISMATCH",
            &f.name,
            span,
            message,
            advice.into_iter().collect(),
        );
        false
    }

    fn check_signed_literal_range(&mut self, v: i128, span: Span, f: &FnDef) {
        if i64::try_from(v).is_err() {
            let advice =
                u64::try_from(v).map(|v| format!("use I64.from_bits({v}) to reinterpret the bits"));
            self.error(
                "TYPE_MISMATCH",
                &f.name,
                span,
                format!("integer literal {v} is out of range for i64"),
                advice.into_iter().collect(),
            );
        }
    }

    /// Checks the last step of `expr`, which has the type `i64`, if it only has literals. The check
    /// of an operand has the steps before it.
    fn check_last_step(&mut self, expr: &Expr, f: &FnDef) {
        if let Err(NoValue::Outside(step, v)) = signed_value(expr)
            && std::ptr::eq(step, expr)
        {
            self.check_signed_literal_range(v, expr.span(), f);
        }
    }

    /// Checks `expr`, which has the type `u64`, in a place for an `i64`. A literal and a calculation
    /// with nothing but literals have no sign of their own. Any other value needs a conversion that
    /// the program writes, because its bits can mean another number.
    pub(super) fn require_signed(
        &mut self,
        expr: &Expr,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        match expr {
            Expr::IntLit(v, span) => self.check_signed_literal_range(*v, *span, f),
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => {
                self.require_signed_tail(then_blk, f, env);
                self.require_signed_tail(else_blk, f, env);
            }
            Expr::Match { arms, .. } => {
                for arm in arms {
                    if !Self::expr_always_terminates(&arm.body) {
                        self.require_signed(&arm.body, f, env);
                    }
                }
            }
            Expr::TierRpc { body, .. } => self.require_signed_tail(body, f, env),
            _ if is_literal_calculation(expr) => {
                if let Err(NoValue::Outside(step, v)) = signed_value(expr) {
                    self.check_signed_literal_range(v, step.span(), f);
                }
            }
            _ if Self::is_guess(expr, env) => {}
            _ => self.refuse_sign(expr, ("u64", "i64"), f),
        }
    }

    fn require_signed_tail(&mut self, block: &Block, f: &FnDef, env: &BTreeMap<String, VarInfo>) {
        if !block_always_terminates(block)
            && let Some(tail) = &block.tail
        {
            self.require_signed(tail, f, env);
        }
    }

    /// Refuses `expr`, which has the type `from`, in a place for a `to`.
    pub(super) fn refuse_sign(&mut self, expr: &Expr, (from, to): (&str, &str), f: &FnDef) {
        let (text, module) = (fmt::format_expr(expr), to.to_uppercase());
        // `v.map(f)` calls `f` with a variable that the program does not have.
        let is_step =
            matches!(expr, Expr::Var(name, _) if name.starts_with(crate::ast::PIPELINE_ARG));
        // A block takes more than one line.
        let (what, text) = match is_step || text.contains('\n') {
            true => ("this value".to_string(), "value".to_string()),
            false => (format!("`{text}`"), text),
        };
        let message = format!("{what} has the type {from}, and this place needs {to}");
        let advice = match to {
            "i64" => "a number above I64.MAX becomes negative",
            _ => "a negative number becomes a large one",
        };
        let converted = format!("{module}.from_bits({text})");
        let place = if is_step { " in a closure" } else { "" };
        let advice = format!("write `{converted}`{place} to keep the 64 bits: {advice}");
        // The span of any other expression is only a part of it.
        let fix = (!is_step && matches!(expr, Expr::Var(..))).then(|| crate::parser::QuickFix {
            span: expr.span(),
            replacement: converted,
        });
        self.error_with_fix(
            "SIGN_MISMATCH",
            &f.name,
            expr.span(),
            message,
            vec![advice],
            fix,
        );
    }

    /// Checks the operands of an operator that reads both as the same kind of integer.
    pub(super) fn check_same_sign(
        &mut self,
        (lhs, lty): (&Expr, &TypeExpr),
        rty: &TypeExpr,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        // The right operand had the type of the left one as its expected type.
        if self.resolve_alias(lty) == &TypeExpr::U64 && self.resolve_alias(rty) == &TypeExpr::I64 {
            self.require_signed(lhs, f, env);
        }
    }

    pub(super) fn check_expr_or_pipeline(
        &mut self,
        expr: &Expr,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        expected: Option<&TypeExpr>,
        in_contract: bool,
    ) -> TypeExpr {
        if let Some(block) = expr.as_block() {
            let mut inner = env.clone();
            let ty = self.check_value_block(block, f, active_tier, &mut inner, expected);
            if let Some(tail) = &block.tail {
                let result = StateAlias::BranchResult(expr.span().place());
                self.moves.state_alias(result, tail, &inner);
            }
            self.sync_env_moved(env);
            return ty;
        }
        if let Some(value) = expr.taken() {
            let ty = self.check_expr(value, f, active_tier, env, expected, in_contract);
            self.take_operand(value, &ty, Goes::To("via `take`"), f, env);
            return ty;
        }
        match expr {
            Expr::IntLit(v, span) => {
                if matches!(
                    expected.map(|ty| self.resolve_alias(ty)),
                    Some(TypeExpr::I64)
                ) {
                    self.check_signed_literal_range(*v, *span, f);
                    TypeExpr::I64
                } else if *v < 0 {
                    TypeExpr::I64
                } else {
                    TypeExpr::U64
                }
            }
            Expr::FloatLit(_, _) => TypeExpr::F64,
            Expr::BoolLit(_, _) => TypeExpr::Bool,
            Expr::StrLit(_, _) => TypeExpr::Str,
            Expr::UnitLit(_) => TypeExpr::Unit,
            Expr::Old(inner, span) => {
                // A nested block can reset the local expression flag, but the
                // enclosing contract still defines the entry snapshot.
                if !self.in_contract {
                    self.error(
                        "OLD_OUTSIDE_CONTRACT",
                        &f.name,
                        *span,
                        "`old(...)` can only be used inside a contract clause".into(),
                        vec![],
                    );
                }
                self.check_old(inner, f, env, *span);
                self.check_expr(inner, f, active_tier, env, expected, self.in_contract)
            }
            Expr::Hole { name, span } => {
                self.hole_counter += 1;
                let id = name
                    .clone()
                    .unwrap_or_else(|| format!("hole_{}", self.hole_counter));
                let exp_ty = expected.cloned().unwrap_or(TypeExpr::Unit);
                let in_scope = env
                    .iter()
                    .filter(|(_, v)| !v.moved)
                    .map(|(k, v)| {
                        let m = if v.linear {
                            "take"
                        } else if v.mutable {
                            "mut"
                        } else {
                            "read"
                        };
                        (k.clone(), m.to_string(), v.ty.display())
                    })
                    .collect();
                let ensures_clauses = f.ensures.iter().map(fmt::format_expr).collect();
                self.holes.push(TypedHoleInfo {
                    id,
                    fn_name: f.name.clone(),
                    line: span.line,
                    col: span.col,
                    expected_type: exp_ty.display(),
                    available_effects: f.uses.clone(),
                    in_scope,
                    ensures_clauses,
                });
                exp_ty
            }
            Expr::Var(name, span) => {
                if let Some(info) = env.get(name).cloned() {
                    self.note_whole((name, &info), How::Reads, *span);
                    if !self.refuse_expired_element(name, info.binding_id, f, *span)
                        && info.moved
                        && !in_contract
                    {
                        self.error(
                            "AFFINE_USE_AFTER_MOVE",
                            &f.name,
                            *span,
                            format!(
                                "use of moved linear value '{}' (previously consumed at line {})",
                                name,
                                info.moved_line.unwrap_or(0)
                            ),
                            vec![format!(
                                "linear typestate '{}' can only be consumed once (prevents double-spend / illegal state reuse)",
                                name
                            )],
                        );
                    }
                    info.ty
                } else {
                    self.error(
                        "UNKNOWN_VAR",
                        &f.name,
                        *span,
                        format!("undefined variable '{}'", name),
                        vec![],
                    );
                    TypeExpr::Unit
                }
            }
            Expr::Unary {
                op,
                expr: inner,
                span,
            } => {
                // The parser represents -2^63 as unary minus applied to a u64 magnitude.
                if let (UnaryOp::Neg, Expr::IntLit(..)) = (op, inner.as_ref()) {
                    self.check_last_step(expr, f);
                    return TypeExpr::I64;
                }
                let ity = self.check_expr(inner, f, active_tier, env, expected, in_contract);
                match op {
                    UnaryOp::Not => {
                        if ity != TypeExpr::Bool {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!("operator '!' expects bool, found {}", ity.display()),
                                vec![],
                            );
                        }
                        TypeExpr::Bool
                    }
                    UnaryOp::Neg => {
                        let ity = self.resolve_alias(&ity).clone();
                        if !ity.is_numeric() {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!("unary '-' expects numeric type, found {}", ity.display()),
                                vec![],
                            );
                        }
                        if ity == TypeExpr::U64 {
                            self.require_signed(inner, f, env);
                        }
                        if ity == TypeExpr::F64 {
                            TypeExpr::F64
                        } else {
                            self.check_last_step(expr, f);
                            TypeExpr::I64
                        }
                    }
                }
            }
            Expr::Binary { op, lhs, rhs, span } => {
                let raw_lty = self.check_expr(lhs, f, active_tier, env, None, in_contract);
                let lty = self.resolve_alias(&raw_lty).clone();
                let held = matches!(op, BinOp::Eq | BinOp::Ne)
                    .then(|| self.operand(lhs, &lty, ParamMode::Read, env));
                let changes = self.changes.len();
                let skipped = if matches!(op, BinOp::And | BinOp::Or)
                    && !self.moves.pending.is_empty()
                {
                    let run_rhs = *op == BinOp::And;
                    let skip = !matches!(lhs.transparent(), Expr::BoolLit(b, _) if *b == run_rhs);
                    let skipped = skip.then(|| self.moves.pending.clone());
                    self.moves.on_condition(lhs, run_rhs);
                    skipped
                } else {
                    None
                };
                // The count of a shift is a number of bits, whatever the sign of the other operand.
                let counts = matches!(op, BinOp::Shl | BinOp::Shr) && !gives_only_literals(rhs);
                let peer = (!counts).then_some(&lty);
                let raw_rty = self.check_expr(rhs, f, active_tier, env, peer, in_contract);
                if let Some(skipped) = skipped {
                    self.moves.join_pending(&skipped);
                }
                self.check_operands_stay(held.as_slice(), f);
                let rty = self.resolve_alias(&raw_rty).clone();
                self.check_same_sign((lhs, &lty), &rty, f, env);
                if [&lty, &rty].contains(&&TypeExpr::I64) {
                    self.check_last_step(expr, f);
                }
                if matches!(op, BinOp::Shl | BinOp::Shr)
                    && let Some(count) = literal_count(rhs)
                    && !(0..64).contains(&count)
                {
                    self.error(
                        "SHIFT_RANGE",
                        &f.name,
                        rhs.span(),
                        format!("a shift by {count} is out of range: the count must be 0 to 63"),
                        vec!["write a count below 64".into()],
                    );
                }
                let lhs_tp =
                    matches!(&lty, TypeExpr::Named(n) if self.active_type_params.contains(n));
                match op {
                    BinOp::Add
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::WrapAdd
                    | BinOp::WrapSub
                    | BinOp::WrapMul
                    | BinOp::Div
                    | BinOp::Mod => {
                        let computes = self.check_arithmetic(op.as_str(), (&lty, &rty), f, *span);
                        // The error is complete. A second one about `u64` would mislead.
                        if !computes && lty == TypeExpr::Str && rty == TypeExpr::Str {
                            TypeExpr::Str
                        } else if lhs_tp {
                            lty
                        } else if lty == TypeExpr::F64 || rty == TypeExpr::F64 {
                            TypeExpr::F64
                        } else if lty == TypeExpr::I64 || rty == TypeExpr::I64 {
                            TypeExpr::I64
                        } else {
                            TypeExpr::U64
                        }
                    }
                    BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                        if !matches!(lty, TypeExpr::U64 | TypeExpr::I64)
                            || !matches!(rty, TypeExpr::U64 | TypeExpr::I64)
                        {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "bitwise '{}' requires integer operands, found {} and {}",
                                    op.as_str(),
                                    lty.display(),
                                    rty.display()
                                ),
                                vec![],
                            );
                        }
                        if lty == TypeExpr::I64 || rty == TypeExpr::I64 {
                            TypeExpr::I64
                        } else {
                            TypeExpr::U64
                        }
                    }
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        if !self.has_order(&lty, &rty) {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "comparison '{}' requires numeric operands, found {} and {}",
                                    op.as_str(),
                                    lty.display(),
                                    rty.display()
                                ),
                                vec![],
                            );
                        }
                        TypeExpr::Bool
                    }
                    BinOp::Eq | BinOp::Ne => {
                        self.check_equality((lhs, &lty), (rhs, &rty), changes, f, env, *span);
                        if self.in_contract {
                            return TypeExpr::Bool;
                        }
                        self.types.depends_on(TypeExpr::Bool, [&lty, &rty])
                    }
                    BinOp::And | BinOp::Or => {
                        if lty != TypeExpr::Bool || rty != TypeExpr::Bool {
                            self.error(
                                "TYPE_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "logical '{}' requires bool operands, found {} and {}",
                                    op.as_str(),
                                    lty.display(),
                                    rty.display()
                                ),
                                vec![],
                            );
                        }
                        TypeExpr::Bool
                    }
                }
            }
            Expr::FieldAccess {
                expr: inner,
                field,
                span,
            } => {
                let before = self.uses_so_far();
                let bty = self.check_expr(inner, f, active_tier, env, None, in_contract);
                if let Expr::TableIndex { .. } = Self::peel_transparent_expr(inner) {
                    self.note_field_only(before, field);
                }
                self.lookup_field_type(&bty, field, &f.name, &f.origin_module, *span)
            }
            Expr::TableIndex { table, key, span } => {
                let is_table = self.tables.contains_key(table);
                if let Some(vinfo) = env.get(table).filter(|_| !is_table).cloned() {
                    if !self.refuse_expired_element(table, vinfo.binding_id, f, *span)
                        && vinfo.moved
                        && !in_contract
                    {
                        self.error(
                            "AFFINE_USE_AFTER_MOVE",
                            &f.name,
                            *span,
                            format!(
                                "use of moved handle '{}' in index expression (moved at line {})",
                                table,
                                vinfo.moved_line.unwrap_or(0)
                            ),
                            vec![format!(
                                "'{}' was moved via `take {}` and can no longer be indexed",
                                table, table
                            )],
                        );
                    }
                    let container = Expr::Var(table.clone(), *span);
                    let held = self.operand(&container, &vinfo.ty, ParamMode::Read, env);
                    let index = (key.as_ref(), KeyUse::LookedUp);
                    let found =
                        self.check_index(index, Some(&vinfo.ty), f, active_tier, env, in_contract);
                    self.check_operands_stay(&[held], f);
                    self.note_element(expr, env, *span);
                    let elem = if self.in_contract {
                        container_elem_ty(&vinfo.ty)
                    } else {
                        self.types.index_result(&vinfo.ty, Some(&found))
                    };
                    elem.unwrap_or_else(|| {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            *span,
                            format!("cannot index value of type {}", vinfo.ty.display()),
                            vec![],
                        );
                        TypeExpr::U64
                    })
                } else {
                    if !in_contract {
                        self.check_effect_and_tier_for_table(table, f, active_tier, *span);
                    }
                    self.check_row_key(table, key, f, active_tier, env, in_contract);
                    self.note_element(expr, env, *span);
                    TypeExpr::Named(table.clone())
                }
            }
            Expr::StructLit { name, fields, span } => {
                self.check_struct_lit(name, fields, *span, f, active_tier, env, in_contract)
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                span,
            } => {
                let made = (typestate.as_str(), variant.as_str());
                self.check_variant_lit(made, fields, *span, f, active_tier, env, in_contract)
            }
            Expr::Call { callee, args, span } => {
                if BUILT_IN.contains(&callee.as_str()) {
                    self.check_builtin_name(callee, *span, f, env);
                }
                // Builtin `secret(val)` helper for testing/wrapping Secret values
                if callee == "secret" && args.len() == 1 {
                    let inner =
                        self.check_expr(&args[0].expr, f, active_tier, env, None, in_contract);
                    return TypeExpr::Secret("owner".into(), Box::new(inner));
                }
                if callee == "taint" && args.len() == 1 {
                    let inner =
                        self.check_expr(&args[0].expr, f, active_tier, env, None, in_contract);
                    return TypeExpr::Tainted(Box::new(inner));
                }

                // Built-in test assertions: `assert(cond)` and `assert_eq(a, b)`
                if callee == "assert" && args.len() == 1 {
                    self.check_read_args(callee, args, f);
                    let cty = self.check_expr(
                        &args[0].expr,
                        f,
                        active_tier,
                        env,
                        Some(&TypeExpr::Bool),
                        in_contract,
                    );
                    if cty != TypeExpr::Bool {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            args[0].span,
                            format!("assert expects bool, found {}", cty.display()),
                            self.unlabel_advice(&cty),
                        );
                    }
                    return TypeExpr::Unit;
                }
                if callee == "assert_eq" && args.len() == 2 {
                    self.check_read_args(callee, args, f);
                    let [lhs, rhs] = [&args[0].expr, &args[1].expr];
                    let lty = self.check_expr(lhs, f, active_tier, env, None, in_contract);
                    let changes = self.changes.len();
                    let rty = self.check_expr(rhs, f, active_tier, env, Some(&lty), in_contract);
                    self.check_same_sign((lhs, &lty), &rty, f, env);
                    self.check_equality((lhs, &lty), (rhs, &rty), changes, f, env, *span);
                    for (side, ty) in [(lhs, &lty), (rhs, &rty)] {
                        let shown = "into `assert_eq`, which shows both values if they differ";
                        self.refuse_secret(ty, shown, f, side.span());
                    }
                    return TypeExpr::Unit;
                }

                // The engines run the closure if a function has the same name.
                let local = env.get(callee).cloned();
                let hides = local.as_ref().is_some_and(hides_function);
                if local.is_some()
                    && !hides
                    && (self.fns.contains_key(callee) || self.extern_fns.contains_key(callee))
                {
                    self.error(
                        "AMBIGUOUS_CALL",
                        &f.name,
                        *span,
                        format!("a non-callable local named `{callee}` hides a function of the same name"),
                        vec![format!("rename the local binding or qualify the function `{callee}` with its module")],
                    );
                }
                if let Some(target_fn) = self.fns.get(callee).filter(|_| !hides).copied() {
                    self.check_callable_invocation(
                        callee,
                        target_fn,
                        None,
                        &target_fn.params,
                        args,
                        *span,
                        f,
                        active_tier,
                        env,
                        in_contract,
                    )
                } else if let Some(ef) = self.extern_fns.get(callee).filter(|_| !hides).cloned() {
                    if !Self::same_module(&f.origin_module, &ef.origin_module)
                        && (ef.is_priv || ef.trusted_stdlib)
                        && !self.diagnostics.iter().any(|d| {
                            d.code == "PRIVATE_SYMBOL_ACCESS"
                                && d.line == span.line
                                && d.col == span.col
                        })
                    {
                        self.error(
                            "PRIVATE_SYMBOL_ACCESS",
                            &f.name,
                            *span,
                            format!(
                                "cannot call private extern function '{}' outside its defining module",
                                callee
                            ),
                            vec!["use the public standard library wrapper instead".into()],
                        );
                    }
                    // Zero-Trust Safe FFI:
                    //   1. User `extern fn` ALWAYS requires `uses { Ffi }`.
                    //      Trusted stdlib `extern fn` requires its declared domain effects.
                    //   2. Return value is AUTOMATICALLY wrapped in `Tainted<T>`!
                    if ef.trusted_stdlib {
                        if let Some(ref effs) = ef.uses {
                            for eff in effs {
                                self.require_effect(eff, f, *span);
                            }
                        } else {
                            self.require_effect("Ffi", f, *span);
                        }
                    } else {
                        self.require_effect("Ffi", f, *span);
                    }
                    if args.len() != ef.params.len() {
                        self.error(
                            "ARG_COUNT_MISMATCH",
                            &f.name,
                            *span,
                            format!(
                                "extern fn '{}' expects {} arguments, got {}",
                                callee,
                                ef.params.len(),
                                args.len()
                            ),
                            vec![],
                        );
                    }
                    for (arg, param) in args.iter().zip(ef.params.iter()) {
                        if param.ty == TypeExpr::Named("HttpHandler".into()) {
                            self.check_http_handler_arg(arg, f, env);
                            continue;
                        }
                        let aty = self.check_expr(
                            &arg.expr,
                            f,
                            active_tier,
                            env,
                            Some(&param.ty),
                            in_contract,
                        );
                        if !self.type_assignable(&aty, &param.ty) {
                            self.error(
                                "FFI_ARG_TYPE",
                                &f.name,
                                arg.span,
                                format!(
                                    "extern {} expects {}, got {}",
                                    callee,
                                    param.ty.display(),
                                    aty.display()
                                ),
                                vec![],
                            );
                        }
                        let goes = format!("into the extern function '{callee}'");
                        self.refuse_secret(&aty, &goes, f, arg.span);
                    }
                    if ef.ret_ty == TypeExpr::Unit {
                        TypeExpr::Unit
                    } else {
                        TypeExpr::Tainted(Box::new(ef.ret_ty))
                    }
                } else if let Some(cinfo) = local {
                    if let Some((fparams, fret)) = cinfo.ty.fn_signature() {
                        if let TypeExpr::Fn { uses, .. } = &cinfo.ty {
                            self.call_signature(callee, uses, f, *span);
                        }
                        if args.len() != fparams.len() {
                            self.error(
                                "ARG_COUNT_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "function parameter '{}' expects {} argument(s), got {}",
                                    callee,
                                    fparams.len(),
                                    args.len()
                                ),
                                vec![],
                            );
                        }
                        let mut operands = Vec::new();
                        for (a, pty) in args.iter().zip(fparams.iter()) {
                            let aty = self.check_expr(
                                &a.expr,
                                f,
                                active_tier,
                                env,
                                Some(pty),
                                in_contract,
                            );
                            operands.push(self.lend_operand(a, &aty, f, env));
                            if !self.type_assignable(&aty, pty) {
                                self.error(
                                    "TYPE_MISMATCH",
                                    &f.name,
                                    a.span,
                                    format!(
                                        "argument to '{}' expects {}, found {}",
                                        callee,
                                        pty.display(),
                                        aty.display()
                                    ),
                                    self.take_out_advice(&aty, Some(pty)).into_iter().collect(),
                                );
                            }
                        }
                        let uses = match &cinfo.ty {
                            TypeExpr::Fn { uses, .. } => uses.as_slice(),
                            _ => &[],
                        };
                        self.check_operands_stay_during(uses, &operands, f);
                        return fret;
                    }
                    if let Some((takes, ret)) = closure_sig(&cinfo.ty) {
                        let mut operands = Vec::new();
                        let mut gets = Vec::new();
                        for a in args {
                            let (e, tier) = (&a.expr, active_tier);
                            let ty = self.check_expr(e, f, tier, env, None, in_contract);
                            operands.push(self.lend_operand(a, &ty, f, env));
                            gets.push((ty, Self::is_guess(e, env)));
                        }
                        let closure = (callee.as_str(), cinfo.binding_id);
                        self.refuse_moved_closure(closure, f, *span);
                        if gets.len() != takes.len() {
                            self.check_operands_stay(&operands, f);
                            self.error(
                                "ARG_COUNT_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "closure '{callee}' expects {} argument(s), got {}",
                                    takes.len(),
                                    gets.len()
                                ),
                                vec![],
                            );
                            return ret;
                        }
                        let found = self.call_closure(closure, &gets, f, active_tier, *span);
                        // The closure can still read them after what it changes.
                        self.check_operands_stay(&operands, f);
                        return found.unwrap_or(ret);
                    }
                    self.error(
                        "UNKNOWN_FUNCTION",
                        &f.name,
                        *span,
                        format!("undefined function '{}'", callee),
                        function_advice(callee),
                    );
                    TypeExpr::Unit
                } else {
                    let labelled = args.first().filter(|_| callee.starts_with("__axiom_"));
                    let label = labelled.map(|arg| {
                        self.check_expr(&arg.expr, f, active_tier, env, None, in_contract)
                    });
                    let (code, message, advice) = match label {
                        // The desugaring looks through the label, but the library function does not.
                        Some(ty @ (TypeExpr::Secret(..) | TypeExpr::Tainted(_))) => {
                            let clean = match ty {
                                TypeExpr::Secret(..) => methods::DECLASSIFY,
                                _ => methods::SANITIZE,
                            };
                            let method = callee.rsplit_once("_vec_").map_or("", |(_, name)| name);
                            (
                                "INFO_FLOW_SECRET_LEAK",
                                format!(
                                    "`{method}` cannot read a labelled value ({})",
                                    ty.display()
                                ),
                                vec![clean.into()],
                            )
                        }
                        _ => (
                            "UNKNOWN_FUNCTION",
                            format!("undefined function '{}'", callee),
                            function_advice(callee),
                        ),
                    };
                    self.error(code, &f.name, *span, message, advice);
                    TypeExpr::Unit
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => {
                let var = env
                    .get(receiver)
                    .filter(|var| !self.takes_self(&var.ty, method));
                let var = var.map(|var| (Expr::Var(receiver.clone(), *span), var.ty.clone()));
                let held = var
                    .as_ref()
                    .map(|(var, ty)| self.operand(var, ty, ParamMode::Read, env));
                let ty = self.check_method_call(
                    receiver,
                    method,
                    args,
                    *span,
                    f,
                    active_tier,
                    env,
                    expected,
                    in_contract,
                );
                self.check_operands_stay(held.as_slice(), f);
                if let Some((var, ty)) = var {
                    self.change_by_method(&var, &ty, method, *span, env);
                }
                ty
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                span,
            } => self.check_method_call_expr(
                receiver,
                method,
                args,
                *span,
                f,
                active_tier,
                env,
                expected,
                in_contract,
            ),
            Expr::Declassify { expr: inner, .. } => self
                .check_expr(inner, f, active_tier, env, None, in_contract)
                .declassified(),
            Expr::Sanitize { expr: inner, .. } => self
                .check_expr(inner, f, active_tier, env, None, in_contract)
                .sanitized(),
            Expr::TierRpc { tier, body, span } => {
                if *tier == Tier::Server {
                    self.require_effect("Net", f, *span);
                } else {
                    self.contract_effect("calls another tier", f, *span);
                }
                let rty = self.in_body(Body::Expression("a block of another tier"), |checker| {
                    checker.check_value_block(body, f, *tier, &mut env.clone(), expected)
                });
                self.sync_env_moved(env);
                let crosses = active_tier == Tier::Client && *tier == Tier::Server;
                if crosses && self.types.has_secret(&rty) {
                    self.error(
                        "TIER_SECRET_CROSSING",
                        &f.name,
                        *span,
                        format!(
                            "@server RPC boundary cannot return Secret value ({}) to @client without `audit declassify(...)`",
                            rty.display()
                        ),
                        vec!["return a non-secret projection or explicitly call `audit declassify(...)`".into()],
                    );
                }
                rty
            }
            Expr::Match {
                scrutinee,
                arms,
                span,
            } => self.check_match_expr(
                scrutinee,
                arms,
                *span,
                f,
                active_tier,
                env,
                expected,
                in_contract,
                false,
            ),
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                span,
            } => {
                let cty = self.check_expr(
                    cond,
                    f,
                    active_tier,
                    env,
                    Some(&TypeExpr::Bool),
                    in_contract,
                );
                if cty != TypeExpr::Bool {
                    self.error(
                        "COND_NOT_BOOL",
                        &f.name,
                        cond.span(),
                        format!("if condition must be bool, found {}", cty.display()),
                        self.unlabel_advice(&cty),
                    );
                }
                let base = self.moves.clone();
                let mut then_env = env.clone();
                self.moves.on_condition(cond, true);
                self.refine_match_bounds(&mut then_env, cond, true);
                let t1 = self.check_value_block(then_blk, f, active_tier, &mut then_env, expected);
                let result = StateAlias::BranchResult(span.place());
                if let Some(tail) = &then_blk.tail {
                    self.moves.state_alias(result, tail, &then_env);
                }
                let then_moves = std::mem::replace(&mut self.moves, base.clone());

                let mut else_env = env.clone();
                self.moves.on_condition(cond, false);
                self.refine_match_bounds(&mut else_env, cond, false);
                let t2 = self.check_value_block(else_blk, f, active_tier, &mut else_env, expected);
                if let Some(tail) = &else_blk.tail {
                    self.moves.state_alias(result, tail, &else_env);
                }
                let else_moves = std::mem::take(&mut self.moves);

                let then_term = block_always_terminates(then_blk);
                let else_term = block_always_terminates(else_blk);
                if !then_term && !else_term && !self.types_branch_compatible(&t1, &t2) {
                    self.error(
                        "TYPE_MISMATCH",
                        &f.name,
                        *span,
                        format!(
                            "if branches have incompatible types: {} vs {}",
                            t1.display(),
                            t2.display()
                        ),
                        vec![],
                    );
                }
                let paths = [
                    (!block_always_leaves(then_blk)).then_some(then_moves),
                    (!block_always_leaves(else_blk)).then_some(else_moves),
                ];
                self.moves = base.after_branches(paths.into_iter().flatten());
                self.sync_env_moved(env);
                match (then_term, else_term) {
                    (true, false) => t2,
                    (false, false) => {
                        match (self.resolve_alias(&t1), self.resolve_alias(&t2)) {
                            (TypeExpr::U64, TypeExpr::I64) => {
                                self.require_signed_tail(then_blk, f, env)
                            }
                            (TypeExpr::I64, TypeExpr::U64) => {
                                self.require_signed_tail(else_blk, f, env)
                            }
                            _ => {}
                        }
                        self.join_branch_types(t1, t2)
                    }
                    _ => t1,
                }
            }
            Expr::Handle {
                body,
                effect,
                arms,
                span,
            } => {
                let handle = (&**body, effect.as_str(), arms.as_slice(), *span);
                self.check_handle(handle, f, active_tier, env, expected, in_contract)
            }
            Expr::Closure { params, body, span } => {
                let has_name = self.named_closure.take() == Some(*span);
                let mut cenv = self.captured_env(env);
                for p in params {
                    let mut vi = self.new_var(TypeExpr::U64, false, false, false);
                    vi.guessed = true;
                    self.bind(&mut cenv, p, vi, f, *span);
                }
                let (ret_ty, facts) =
                    self.check_closure_body(body, f, active_tier, cenv, None, in_contract);
                if !has_name {
                    // Nothing tells later which closure runs.
                    let handled = std::mem::take(&mut self.handled_effects);
                    self.run_closure("closure", &facts, f, *span);
                    self.handled_effects = handled;
                }
                TypeExpr::Named(format!("__Closure<{},{}>", params.len(), ret_ty.display()))
            }
            Expr::Comptime { expr: inner, span } => {
                self.check_builtin_name("comptime", *span, f, env);
                let pure_fn = FnDef {
                    tier: Tier::Shared,
                    reactive: false,
                    memo: false,
                    fast_math: false,
                    is_drop_glue: false,
                    is_priv: false,
                    origin_module: f.origin_module.clone(),
                    name: f.name.clone(),
                    type_params: f.type_params.clone(),
                    type_bounds: f.type_bounds.clone(),
                    effect_params: f.effect_params.clone(),
                    params: Vec::new(),
                    ret_ty: f.ret_ty.clone(),
                    uses: Vec::new(),
                    fails: Vec::new(),
                    requires: Vec::new(),
                    ensures_bind: None,
                    ensures: Vec::new(),
                    decreases: None,
                    body: Block {
                        stmts: Vec::new(),
                        tail: None,
                        span: f.span,
                    },
                    span: f.span,
                };
                let saved_handled = std::mem::take(&mut self.handled_effects);
                let outer = self.closure.take();
                let prev_diag = self.diagnostics.len();
                let ty = self.in_value_body(("`comptime`", None), inner, f, |checker| {
                    let (env, tier) = (&mut env.clone(), Tier::Shared);
                    let ty = checker.check_expr(inner, &pure_fn, tier, env, expected, false);
                    (Self::is_guessed_ty(inner, &ty, env), ty)
                });
                self.handled_effects = saved_handled;
                self.closure = outer;
                for d in &mut self.diagnostics[prev_diag..] {
                    if d.code == "UNDECLARED_EFFECT" {
                        d.code = "COMPTIME_IMPURE".into();
                        d.message = format!(
                            "comptime(...) must be pure (cannot invoke side effects at compile time): {}",
                            d.message
                        );
                    }
                }
                ty
            }
            Expr::Try { expr: inner, span } => {
                // One part of the value goes to the caller, the other is the value of `e`.
                self.keep(inner);
                let inner_ty = self.check_expr(inner, f, active_tier, env, None, in_contract);
                let Some(kind) = self.classify_try_ty(&inner_ty) else {
                    // Legacy `fails { ... }` transparent propagation (e.g. `checked_div(a, b)?`)
                    return inner_ty;
                };
                let advice = self.unlabel_advice(&inner_ty);
                if !advice.is_empty() {
                    let message = format!(
                        "`?` leaves the function or not, which shows what a value of type `{}` is",
                        inner_ty.display()
                    );
                    self.error("TYPE_MISMATCH", &f.name, *span, message, advice);
                }
                self.take_value(
                    inner,
                    &inner_ty,
                    Goes::To("out of its owner via `?`"),
                    f,
                    env,
                );
                let ends_fn = self.check_try_target(f, *span);
                if ends_fn {
                    self.unconsumed.extend(self.moves.pending.keys());
                }
                let ret_kind = self.classify_try_ty(&f.ret_ty);
                match kind {
                    TryKind::Option { ok_ty, .. } | TryKind::Result { ok_ty, .. } if !ends_fn => {
                        ok_ty
                    }
                    TryKind::Option { ok_ty, .. } => {
                        if !matches!(ret_kind, Some(TryKind::Option { .. })) {
                            self.error(
                                "TRY_RETURN_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "the `?` operator on `{}` can only be used in a function returning `Option<...>`, found return type `{}`",
                                    inner_ty.display(),
                                    f.ret_ty.display()
                                ),
                                vec!["change the enclosing function's return type to `Option<...>` or handle with `match`".into()],
                            );
                        }
                        ok_ty
                    }
                    TryKind::Result { ok_ty, err_ty, .. } => {
                        match ret_kind {
                            Some(TryKind::Result {
                                err_ty: ret_err_ty, ..
                            }) => {
                                if !self.type_assignable(&err_ty, &ret_err_ty) {
                                    self.error(
                                        "TRY_RETURN_MISMATCH",
                                        &f.name,
                                        *span,
                                        format!(
                                            "the `?` operator cannot propagate error type `{}` into function return error type `{}`",
                                            err_ty.display(),
                                            ret_err_ty.display()
                                        ),
                                        vec![format!(
                                            "align error types (`{}` vs `{}`) or map the error with `match`",
                                            err_ty.display(),
                                            ret_err_ty.display()
                                        )],
                                    );
                                }
                            }
                            _ => {
                                self.error(
                                    "TRY_RETURN_MISMATCH",
                                    &f.name,
                                    *span,
                                    format!(
                                        "the `?` operator on `{}` can only be used in a function returning `Result<..., E>`, found return type `{}`",
                                        inner_ty.display(),
                                        f.ret_ty.display()
                                    ),
                                    vec!["change the enclosing function's return type to `Result<..., E>` or handle with `match`".into()],
                                );
                            }
                        }
                        ok_ty
                    }
                }
            }
            Expr::FormatStr { parts, span } => {
                let mut any_tainted = false;
                for p in parts {
                    if let FormatPart::Expr(pe) = p {
                        let pty = self.check_expr(pe, f, active_tier, env, None, in_contract);
                        if !self.refuse_secret(&pty, "into a format string", f, *span) {
                            self.refuse_no_text(&pty, f, pe.span());
                        }
                        if self.types.has_tainted(&pty) {
                            any_tainted = true;
                        }
                    }
                }
                if any_tainted {
                    TypeExpr::Tainted(Box::new(TypeExpr::Str))
                } else {
                    TypeExpr::Str
                }
            }
            Expr::VecLit { elems, .. } => {
                self.check_vec_lit(expr, elems, expected, f, active_tier, env, in_contract)
            }
        }
    }
}

/// Is each value that `expr` can choose a calculation with nothing but literals?
fn gives_only_literals(expr: &Expr) -> bool {
    let tail = |block: &Block| block.tail.as_deref().is_some_and(gives_only_literals);
    if let Some(block) = expr.as_block() {
        return tail(block);
    }
    match expr {
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => tail(then_blk) && tail(else_blk),
        Expr::Match { arms, .. } => arms.iter().all(|arm| gives_only_literals(&arm.body)),
        _ => is_literal_calculation(expr),
    }
}

/// A calculation with nothing but integer literals.
pub(super) fn is_literal_calculation(expr: &Expr) -> bool {
    match expr {
        Expr::IntLit(..) => true,
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
            ..
        }
        | Expr::Comptime { expr, .. } => is_literal_calculation(expr),
        Expr::Binary { lhs, rhs, .. } => is_literal_calculation(lhs) && is_literal_calculation(rhs),
        _ => false,
    }
}
