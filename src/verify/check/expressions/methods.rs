use super::super::*;
use crate::opt::generic_types::unlabelled;
use crate::verify::expr_ty::{
    converts_to_elem, is_pipeline_method, pipeline_elem_ty, pipeline_ty, vec_elem_arg, vec_elem_ty,
    view_projection_ty, view_receiver, wrong_elem,
};

const SANITIZE: &str = "use `sanitize(...)` on the value first";
const DECLASSIFY: &str = "use `audit declassify(...)` on the value first";

impl Checker<'_> {
    /// Checks the arguments of `method` on `vector`, which has the type `vec_ty`.
    #[allow(clippy::too_many_arguments)]
    fn check_vec_args(
        &mut self,
        (vector, vec_ty): (&Expr, &str),
        method: &str,
        args: &[CallArg],
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) {
        let elem = vec_elem_ty(vec_ty);
        let op = builtins::lookup(vec_ty, method, false);
        for (nth, a) in args.iter().enumerate() {
            let elem = elem.as_ref().filter(|_| vec_elem_arg(method) == Some(nth));
            let index = (vec_ty == "Vec").then_some(&TypeExpr::U64);
            let expected = elem.or(index);
            let found = self.check_expr(&a.expr, f, active_tier, env, expected, in_contract);
            let Some(elem) = elem else {
                if let Some(op) = op {
                    self.check_op_arg(op, nth, &a.expr, &found, f, env);
                }
                continue;
            };
            if elements::keeps_value(method) {
                self.keep_value(&a.expr, elem, f, env, in_contract);
            }
            // Only `u64` is a guess, and what is made of it: `-x`, `[x]`. The native backends and the
            // interpreter refuse the wrong values among these.
            if Self::is_guessed_ty(&a.expr, &found, env) || Self::is_guess(vector, env) {
                continue;
            }
            if !self.vec_takes(&found, elem, method == "contains") {
                self.refuse_elem((vector, vec_ty), &found, f, a.span);
            }
        }
    }

    /// Whether a vector of `elem` takes a value of type `found`, or only compares with it.
    fn vec_takes(&self, found: &TypeExpr, elem: &TypeExpr, compares: bool) -> bool {
        let [mut found, mut elem] = [found, elem].map(|ty| self.resolve_alias(ty).clone());
        if compares {
            // No label gets into the vector.
            [found, elem] = [found, elem].map(|ty| self.resolve_alias(&unlabelled(&ty)).clone());
        }
        // The engines refuse the copies of a generic function that get a wrong type.
        let is_param =
            |ty: &TypeExpr| matches!(ty, TypeExpr::Named(n) if self.active_type_params.contains(n));
        self.type_assignable(&found, &elem)
            || converts_to_elem(&found, &elem)
            || closure_sig(&found).is_some() && closure_sig(&elem).is_some()
            || is_param(&found)
            || is_param(&elem)
    }

    /// Refuses to put a value of type `found` into `vector`, which has the type `vec_ty`.
    pub(in crate::verify::check) fn refuse_elem(
        &mut self,
        (vector, vec_ty): (&Expr, &str),
        found: &TypeExpr,
        f: &FnDef,
        span: Span,
    ) {
        let advice = match self.resolve_alias(found) {
            TypeExpr::Tainted(_) => SANITIZE.into(),
            TypeExpr::Secret(..) => DECLASSIFY.into(),
            TypeExpr::Unit => "put a value in the vector".into(),
            ty if vec_ty == "Vec" && !converts_to_elem(ty, &TypeExpr::U64) => {
                let elem = match ty {
                    TypeExpr::Typestate(name, _) => name.clone(),
                    ty => ty.display(),
                };
                match vector {
                    Expr::Var(name, _) => {
                        format!("make the vector with `let mut {name} = Vec<{elem}>.new();`")
                    }
                    _ => format!("make the vector with `Vec<{elem}>.new()`"),
                }
            }
            _ => "convert the value, or make a vector of its type".into(),
        };
        let message = wrong_elem(vec_ty, &found.display());
        self.error("TYPE_MISMATCH", &f.name, span, message, vec![advice]);
    }

    pub(in crate::verify::check) fn is_string(&self, ty: &TypeExpr) -> bool {
        let ty = self.resolve_alias(ty);
        match ty {
            TypeExpr::Tainted(_) | TypeExpr::Secret(..) => {
                self.resolve_alias(&unlabelled(ty)) == &TypeExpr::Str
            }
            _ => ty == &TypeExpr::Str,
        }
    }

    fn check_op(&mut self, op: &builtins::Op, count: usize, columns: usize, f: &FnDef, span: Span) {
        if !op.accepts(count, columns) {
            self.error(
                "ARG_COUNT_MISMATCH",
                &f.name,
                span,
                format!(
                    "{}.{} expects ({}) but got {} arguments",
                    op.display_owner(),
                    op.name,
                    op.params.join(", "),
                    count
                ),
                vec![],
            );
        }
        if !matches!(op.effect, "" | builtins::TABLE)
            && !(self.in_contract && op.owner == "Channel" && op.name == "len")
        {
            self.require_effect(op.effect, f, span);
        }
    }

    /// Checks the arguments of `op`, and gives the type of each.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::verify::check) fn check_op_args(
        &mut self,
        op: &builtins::Op,
        args: &[CallArg],
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> Vec<TypeExpr> {
        let mut check = |(nth, arg): (usize, &CallArg)| {
            let expected = op.param_ty(nth);
            let expected = expected.as_ref();
            let found = self.check_expr(&arg.expr, f, active_tier, env, expected, in_contract);
            self.check_op_arg(op, nth, &arg.expr, &found, f, env);
            found
        };
        args.iter().enumerate().map(&mut check).collect()
    }

    /// Checks that `op` takes `arg`, which has the type `found`, as its argument `nth`.
    pub(in crate::verify::check) fn check_op_arg(
        &mut self,
        op: &builtins::Op,
        nth: usize,
        arg: &Expr,
        found: &TypeExpr,
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let Some(expected) = op.param_ty(nth) else {
            return;
        };
        let mut value = self.resolve_alias(found).clone();
        if let (true, TypeExpr::Tainted(text)) = (op.owner == "Str", &value) {
            // What the operations on text read stays with the program.
            value = self.resolve_alias(text).clone();
        }
        if self.type_assignable(&value, &expected) || Self::is_guessed_ty(arg, &value, env) {
            return;
        }
        let advice = match (&value, &expected) {
            (TypeExpr::Tainted(_), _) => SANITIZE.to_string(),
            (TypeExpr::Secret(..), _) => DECLASSIFY.to_string(),
            (TypeExpr::U64 | TypeExpr::I64, TypeExpr::F64) => match arg {
                Expr::IntLit(n, _) => format!("write `{n}.0`"),
                _ => "use a value of type f64".into(),
            },
            (TypeExpr::I64, TypeExpr::U64) => {
                "use a `u64`, or `U64.from_bits(...)` after a check that the value is not negative"
                    .into()
            }
            _ => format!("use a value of type {}", expected.display()),
        };
        self.error(
            "TYPE_MISMATCH",
            &f.name,
            arg.span(),
            format!(
                "`{}` of {} takes {} here, found {}",
                op.name,
                op.display_owner(),
                expected.display(),
                found.display()
            ),
            vec![advice],
        );
    }

    fn check_instance_op(
        &mut self,
        owner: &str,
        method: &str,
        count: usize,
        f: &FnDef,
        span: Span,
    ) -> bool {
        if let Some(op) = builtins::lookup(owner, method, false) {
            self.check_op(op, count, 0, f, span);
            // `set`, `remove` and `clear` drop values of a map.
            if op.mutates && op.name != "reserve" {
                if let Some((_, value)) = parse_map_kv_tys(owner) {
                    self.require_drop_effects(&value, f, span);
                }
            }
            op.mutates
        } else {
            false
        }
    }

    fn check_str_method(
        &mut self,
        method: &str,
        args: &[CallArg],
        f: &FnDef,
        span: Span,
    ) -> TypeExpr {
        self.check_instance_op("str", method, args.len(), f, span);
        self.container_method_ty("str", method, &f.name, span)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_method_call(
        &mut self,
        receiver: &str,
        method: &str,
        args: &[CallArg],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        expected: Option<&TypeExpr>,
        in_contract: bool,
    ) -> TypeExpr {
        let receiver = &receiver.to_string();
        let method = &method.to_string();
        let span = &span;

        let op = builtins::lookup(receiver, method, true);
        if let Some(op) = op {
            self.check_op(op, args.len(), 0, f, *span);
        } else if builtins::is_module(receiver) && !self.tables.contains_key(receiver) {
            self.error(
                "UNKNOWN_METHOD",
                &f.name,
                *span,
                format!("{receiver} has no method '{method}'"),
                builtins::suggest(receiver, method, true),
            );
            return TypeExpr::Unit;
        }
        let builtin_ty = op.map_or(TypeExpr::Unit, |op| op.result(receiver));
        let has_own_check = method == "from_bits" || receiver == "Range";
        let found = match op.filter(|_| !has_own_check) {
            Some(op) => self.check_op_args(op, args, f, active_tier, env, in_contract),
            None => Vec::new(),
        };
        match receiver.as_str() {
            "U64" | "I64" if method == "from_bits" => {
                let input = if builtin_ty == TypeExpr::U64 {
                    TypeExpr::I64
                } else {
                    TypeExpr::U64
                };
                for arg in args {
                    let ty =
                        self.check_expr(&arg.expr, f, active_tier, env, Some(&input), in_contract);
                    let fits = match &arg.expr {
                        Expr::IntLit(n, _) if input == TypeExpr::I64 => i64::try_from(*n).is_ok(),
                        Expr::IntLit(n, _) => u64::try_from(*n).is_ok(),
                        Expr::Unary {
                            op: UnaryOp::Neg,
                            expr,
                            ..
                        } => {
                            !matches!(expr.as_ref(), Expr::IntLit(n, _) if !(-i128::from(i64::MAX)..=-i128::from(i64::MIN)).contains(n))
                        }
                        _ => true,
                    };
                    if arg.mode != ParamMode::Read || self.resolve_alias(&ty) != &input || !fits {
                        self.error(
                            "TYPE_MISMATCH",
                            &f.name,
                            arg.span,
                            format!(
                                "{receiver}.from_bits requires a read argument that fits in {}",
                                input.display()
                            ),
                            vec![],
                        );
                    }
                }
                builtin_ty
            }
            "Net" if op.is_some() => {
                for (a, aty) in args.iter().zip(found) {
                    if aty.is_secret() {
                        self.error(
                            "INFO_FLOW_SECRET_LEAK",
                            &f.name,
                            a.span,
                            format!(
                                "cannot transmit Secret value ({}) over network via Net.{}",
                                aty.display(),
                                method
                            ),
                            vec!["use `audit declassify(...)` at an explicit boundary".into()],
                        );
                    }
                }
                builtin_ty
            }
            "Fs" if op.is_some() => {
                for (a, aty) in args.iter().zip(found) {
                    if aty.is_secret() {
                        self.error(
                            "INFO_FLOW_SECRET_LEAK",
                            &f.name,
                            a.span,
                            format!(
                                "cannot write Secret value ({}) to filesystem via Fs.{}",
                                aty.display(),
                                method
                            ),
                            vec!["use `audit declassify(...)` at an explicit boundary".into()],
                        );
                    }
                }
                builtin_ty
            }
            "Out" => {
                for (a, aty) in args.iter().zip(found) {
                    if aty.is_secret() {
                        self.error(
                            "INFO_FLOW_SECRET_LEAK",
                            &f.name,
                            a.span,
                            "cannot emit Secret value into Out buffer".into(),
                            vec![],
                        );
                    }
                }
                builtin_ty
            }
            "Console" | "AuditLog" if op.is_some() => {
                for (a, aty) in args.iter().zip(found) {
                    if aty.is_secret() {
                        self.error(
                                    "INFO_FLOW_SECRET_LEAK",
                                    &f.name,
                                    a.span,
                                    format!(
                                        "information-flow policy violation: cannot emit Secret value ({}) to sink '{}.{}'",
                                        aty.display(),
                                        receiver,
                                        method
                                    ),
                                    vec![
                                        "remove secret field from log/console call".into(),
                                        "or wrap with `audit declassify(...)` if explicitly audited".into(),
                                    ],
                                );
                    }
                    if receiver == "AuditLog" && aty.is_tainted() {
                        self.error(
                            "INFO_FLOW_TAINTED_SINK",
                            &f.name,
                            a.span,
                            format!(
                                "cannot write Tainted value ({}) to AuditLog without sanitize(...)",
                                aty.display()
                            ),
                            vec!["wrap untrusted input with `sanitize(...)`".into()],
                        );
                    }
                }

                builtin_ty
            }
            "Range" if method == "new" && args.len() == 2 => {
                let [start, end] = [&args[0].expr, &args[1].expr];
                pipeline_ty(&self.check_range(start, end, f, active_tier, env, in_contract))
            }
            _ if op.is_some() => {
                if let TypeExpr::Named(name) = &builtin_ty {
                    if parse_map_kv_tys(name).is_some() {
                        return self.new_map_ty(name, method, expected, f, *span);
                    }
                }
                if let (TypeExpr::Named(base), Some(TypeExpr::Named(n))) = (&builtin_ty, expected) {
                    if matches!(base.as_str(), "Vec" | "Channel")
                        && n.split_once('<').is_some_and(|(prefix, _)| prefix == base)
                    {
                        return TypeExpr::Named(n.clone());
                    }
                }
                builtin_ty
            }
            other => {
                if let Some(vinfo) = env.get(other).cloned() {
                    if (method == "drop" || method == "__drop")
                        && self.custom_drop(&vinfo.ty).is_some()
                    {
                        self.error(
                            "EXPLICIT_DROP",
                            &f.name,
                            *span,
                            "Drop is called automatically at scope exit".into(),
                            vec![],
                        );
                        return TypeExpr::Unit;
                    }
                    if vinfo.moved && !in_contract {
                        self.error(
                                    "AFFINE_USE_AFTER_MOVE",
                                    &f.name,
                                    *span,
                                    format!(
                                        "use of moved value '{}' in '{}.{}' (previously moved at line {})",
                                        other,
                                        other,
                                        method,
                                        vinfo.moved_line.unwrap_or(0)
                                    ),
                                    vec![format!(
                                        "'{}' transferred ownership via `take {}` and cannot be used afterward",
                                        other, other
                                    )],
                                );
                    }
                    if self.is_string(&vinfo.ty) {
                        return self.check_str_method(method, args, f, *span);
                    }

                    if let TypeExpr::Named(n) = &vinfo.ty {
                        if vinfo.ty == TypeExpr::Named("Vec".into()) {
                            if let Some(ty) = self.check_pipeline_method(
                                &TypeExpr::U64,
                                method,
                                args,
                                *span,
                                f,
                                active_tier,
                                env,
                                in_contract,
                            ) {
                                return ty;
                            }
                        }
                        let writes = self.check_instance_op(n, method, args.len(), f, *span);
                        if writes {
                            self.note_change(vinfo.binding_id, other);
                        }
                        if writes && !vinfo.mutable {
                            self.error("IMMUTABLE_MUTATION",&f.name,*span,format!("cannot call mutating method '{other}.{method}' on immutable {n}"),vec![format!("declare `let mut {other} = ...;`")]);
                        }
                        if vec_elem_ty(n).is_some() {
                            let vector = Expr::Var(other.to_string(), *span);
                            self.check_vec_args(
                                (&vector, n),
                                method,
                                args,
                                f,
                                active_tier,
                                env,
                                in_contract,
                            );
                            return self.container_method_ty(n, method, &f.name, *span);
                        }
                        if let Some((k, v)) = parse_map_kv_tys(n) {
                            self.check_map_args(
                                method,
                                args,
                                (&k, &v),
                                f,
                                active_tier,
                                env,
                                in_contract,
                            );
                            return self.container_method_ty(n, method, &f.name, *span);
                        }
                        if n == "Tensor" || n == "StrBuf" || parse_channel_elem_ty(n).is_some() {
                            if let (Some(elem), "send", [arg]) =
                                (parse_channel_elem_ty(n), method.as_str(), args)
                            {
                                self.check_sent(
                                    arg,
                                    &elem,
                                    other,
                                    f,
                                    active_tier,
                                    env,
                                    in_contract,
                                );
                            } else if let Some(op) = builtins::lookup(n, method, false) {
                                self.check_op_args(op, args, f, active_tier, env, in_contract);
                            }
                            return self.container_method_ty(n, method, &f.name, *span);
                        }
                    }
                    // Trait-bounded generic type parameter method call (`fn f<T: Area>(x: T) { x.area() }`)
                    if let TypeExpr::Named(ref tp) = vinfo.ty {
                        if self.active_type_params.contains(tp) {
                            let bounds =
                                self.active_type_bounds.get(tp).cloned().unwrap_or_default();
                            let mut found_sig = None;
                            for tr_name in &bounds {
                                if let Some(tr_def) = self.traits.get(tr_name) {
                                    if let Some(msig) =
                                        tr_def.methods.iter().find(|m| m.name == *method)
                                    {
                                        found_sig = Some(msig.clone());
                                        break;
                                    }
                                }
                            }
                            if let Some(msig) = found_sig {
                                let name = format!("{tp}.{method}");
                                self.call_signature(&name, &msig.uses, f, *span);
                                let mut self_subst = BTreeMap::new();
                                self_subst.insert("Self".to_string(), TypeExpr::Named(tp.clone()));
                                let expected_params =
                                    if msig.params.first().is_some_and(|p| p.name == "self") {
                                        &msig.params[1..]
                                    } else {
                                        &msig.params[..]
                                    };
                                if args.len() != expected_params.len() {
                                    self.error(
                                        "ARG_COUNT_MISMATCH",
                                        &f.name,
                                        *span,
                                        format!(
                                            "trait method '{}.{}' expects {} arguments, got {}",
                                            tp,
                                            method,
                                            expected_params.len(),
                                            args.len()
                                        ),
                                        vec![],
                                    );
                                }
                                for (arg, param) in args.iter().zip(expected_params.iter()) {
                                    let pty = subst_type_expr(&param.ty, &self_subst);
                                    let aty = self.check_expr(
                                        &arg.expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&pty),
                                        in_contract,
                                    );
                                    if !self.type_assignable(&aty, &pty) {
                                        self.error(
                                            "TYPE_MISMATCH",
                                            &f.name,
                                            arg.span,
                                            format!(
                                                "argument '{}' expects {}, found {}",
                                                param.name,
                                                pty.display(),
                                                aty.display()
                                            ),
                                            vec![],
                                        );
                                    }
                                }
                                return subst_type_expr(&msig.ret_ty, &self_subst);
                            } else {
                                self.error(
                                            "TRAIT_BOUND_MISSING_METHOD",
                                            &f.name,
                                            *span,
                                            format!(
                                                "type parameter '{}' has no trait bound providing method '{}'",
                                                tp, method
                                            ),
                                            vec![format!(
                                                "add a trait bound `fn {}<{}: SomeTrait>(...)` defining `{}`",
                                                f.name, tp, method
                                            )],
                                        );
                                return TypeExpr::Unit;
                            }
                        }
                    }
                    let resolved_recv_ty = self.resolve_alias(&vinfo.ty).clone();
                    let receiver_named = match &resolved_recv_ty {
                        TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => Some(n.clone()),
                        _ => None,
                    };
                    if let Some(ref tname) = receiver_named {
                        if let Some(mf) = self
                            .impl_methods
                            .get(&(tname.clone(), method.clone()))
                            .cloned()
                        {
                            let has_self = mf.params.first().is_some_and(|p| p.name == "self");
                            if !has_self {
                                self.error(
                                            "STATIC_METHOD_ON_INSTANCE",
                                            &f.name,
                                            *span,
                                            format!(
                                                "method '{}.{}' does not take `self` and must be called on type '{}'",
                                                tname, method, tname
                                            ),
                                            vec![format!("call `{}.{}(...)` instead", tname, method)],
                                        );
                            } else if let Some(self_param) = mf.params.first() {
                                if self_param.mode == ParamMode::Mut {
                                    let receiver = Expr::Var(other.to_string(), *span);
                                    let call = format!("{tname}.{method}");
                                    let method = (&receiver, call.as_str());
                                    self.check_receiver_overlap(method, args, f, active_tier, env);
                                    self.note_change(vinfo.binding_id, other);
                                }
                                if self_param.mode == ParamMode::Mut && !vinfo.mutable {
                                    self.error(
                                                "IMMUTABLE_MUTATION",
                                                &f.name,
                                                *span,
                                                format!(
                                                    "cannot call `mut self` method '{}.{}' on immutable binding '{}'",
                                                    tname, method, other
                                                ),
                                                vec![format!("declare `mut {}`", other)],
                                            );
                                }
                                if self_param.mode == ParamMode::Take {
                                    if !self.is_owned(&vinfo)
                                        && self.is_owned_heap_handle_ty(&vinfo.ty)
                                    {
                                        self.error(
                                                    "MVS_MOVE_FROM_BORROW",
                                                    &f.name,
                                                    *span,
                                                    format!(
                                                        "cannot call `take self` method '{}.{}' on borrowed '{}'",
                                                        tname, method, other
                                                    ),
                                                    vec![],
                                                );
                                    }
                                    self.mark_var_moved(env, other, span.line);
                                }
                            }
                            let expected_params = if has_self {
                                &mf.params[1..]
                            } else {
                                &mf.params[..]
                            };
                            if mf.origin_module.as_deref() == Some("<stdlib>/std_result")
                                && mf.name == "unwrap_or"
                                && self.is_owned_heap_handle_ty(&mf.ret_ty)
                            {
                                self.error(
                                    "DROP_ALIAS",
                                    &f.name,
                                    *span,
                                    format!(
                                        "cannot move owned handle ({}) out of `{}` via `unwrap_or`; match and borrow the inner value instead",
                                        mf.ret_ty.display(),
                                        tname
                                    ),
                                    vec![],
                                );
                            }
                            let cname = format!("{}.{}", tname, method);
                            return self.check_callable_invocation(
                                &cname,
                                &mf,
                                expected_params,
                                args,
                                *span,
                                f,
                                active_tier,
                                env,
                                in_contract,
                            );
                        }
                    }
                }
                if let Some(mf) = self
                    .impl_methods
                    .get(&(other.to_string(), method.clone()))
                    .cloned()
                {
                    if mf.params.first().is_none_or(|p| p.name != "self") {
                        let cname = format!("{}.{}", other, method);
                        return self.check_callable_invocation(
                            &cname,
                            &mf,
                            &mf.params,
                            args,
                            *span,
                            f,
                            active_tier,
                            env,
                            in_contract,
                        );
                    }
                }
                if let Some(eff_def) = self.effects.get(other).cloned() {
                    self.require_effect(other, f, *span);
                    if let Some(op) = eff_def.ops.iter().find(|o| o.name == *method) {
                        if args.len() != op.params.len() {
                            self.error(
                                "ARG_COUNT_MISMATCH",
                                &f.name,
                                *span,
                                format!(
                                    "effect op '{}.{}' expects {} arguments, got {}",
                                    other,
                                    method,
                                    op.params.len(),
                                    args.len()
                                ),
                                vec![],
                            );
                        }
                        for (arg, param) in args.iter().zip(op.params.iter()) {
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
                                    "TYPE_MISMATCH",
                                    &f.name,
                                    arg.span,
                                    format!(
                                        "effect op '{}.{}' parameter '{}' expects {}, found {}",
                                        other,
                                        method,
                                        param.name,
                                        param.ty.display(),
                                        aty.display()
                                    ),
                                    vec![],
                                );
                            }
                        }
                        op.ret_ty.clone()
                    } else {
                        self.error(
                            "UNKNOWN_EFFECT_OP",
                            &f.name,
                            *span,
                            format!("effect '{}' has no operation '{}'", other, method),
                            vec![],
                        );
                        TypeExpr::Unit
                    }
                } else if self.tables.contains_key(other) {
                    let Some(op) = builtins::lookup(builtins::TABLE, method, false) else {
                        self.error(
                            "UNKNOWN_METHOD",
                            &f.name,
                            *span,
                            format!("{other} has no method '{method}'"),
                            builtins::suggest(builtins::TABLE, method, false),
                        );
                        return TypeExpr::Unit;
                    };
                    self.check_op(op, args.len(), self.tables[other].fields.len(), f, *span);
                    self.check_effect_and_tier_for_table(other, f, active_tier, *span);
                    self.check_contract_table_call(other, method, f, *span);
                    self.check_column_write(other, method, args, f, *span);
                    for (aidx, a) in args.iter().enumerate() {
                        if op.params.get(aidx) == Some(&"Column") {
                            if let Expr::Var(col_name, cspan) = &a.expr {
                                let _ = self.lookup_table_field(other, col_name, &f.name, *cspan);
                                continue;
                            }
                        }

                        if op.params.get(aidx) == Some(&"GpuFn") {
                            if let Expr::Var(gpu_fn_name, gspan) = &a.expr {
                                if let Some(gfn) = self.fns.get(gpu_fn_name).copied() {
                                    if gfn.tier != Tier::Gpu {
                                        self.error(
                                            "GPU_FN_REQUIRED",
                                            &f.name,
                                            *gspan,
                                            format!(
                                                "gpu_apply requires a `@gpu fn`, but '{}' is {}",
                                                gpu_fn_name,
                                                gfn.tier.as_str()
                                            ),
                                            vec![format!("annotate `{}` with `@gpu`", gpu_fn_name)],
                                        );
                                    }
                                    if !gfn.uses.is_empty() {
                                        self.error(
                                                    "GPU_FN_IMPURE",
                                                    &f.name,
                                                    *gspan,
                                                    format!(
                                                        "@gpu fn '{}' must be pure (cannot declare `uses {{ ... }}`)",
                                                        gpu_fn_name
                                                    ),
                                                    vec!["remove side effects from @gpu kernel function".into()],
                                                );
                                    }
                                } else {
                                    self.error(
                                        "UNKNOWN_FUNCTION",
                                        &f.name,
                                        *gspan,
                                        format!("undefined @gpu function '{}'", gpu_fn_name),
                                        vec![],
                                    );
                                }
                                continue;
                            }
                        }
                        let aty = self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        self.keep_value(&a.expr, &aty, f, env, in_contract);
                        if aty.is_tainted() {
                            self.error(
                                "INFO_FLOW_TAINTED_SINK",
                                &f.name,
                                a.span,
                                format!(
                                    "cannot pass Tainted value ({}) into table '{}.{}'",
                                    aty.display(),
                                    other,
                                    method
                                ),
                                vec!["sanitize untrusted input first".into()],
                            );
                        }
                    }
                    op.result(other)
                } else {
                    self.error(
                        "UNKNOWN_RECEIVER",
                        &f.name,
                        *span,
                        format!("unknown effect or table '{}.{}'", other, method),
                        vec![],
                    );
                    TypeExpr::Unit
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_method_call_expr(
        &mut self,
        receiver: &Expr,
        method: &str,
        args: &[CallArg],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        _expected: Option<&TypeExpr>,
        in_contract: bool,
    ) -> TypeExpr {
        if let Some(name) = view_receiver(receiver, method, args) {
            if let Some(ret) = env
                .get(name)
                .and_then(|v| view_projection_ty(&v.ty, method))
            {
                // The interpreter snapshots handles, not their mutable storage.
                let mutable_input = f
                    .params
                    .iter()
                    .any(|p| p.name == name && p.mode != ParamMode::Read);
                if !in_contract || mutable_input {
                    self.error(
                        "INVALID_SPEC_VIEW",
                        &f.name,
                        span,
                        "use view() only in specifications on read-only inputs, results or locals"
                            .into(),
                        vec![],
                    );
                }
                if let Some(arg) = args.first() {
                    // Restrict indices to pure, total terms, including in requires.
                    let index = match &arg.expr {
                        Expr::Var(x, _) => env.get(x).is_some_and(|v| v.ty == TypeExpr::U64),
                        Expr::IntLit(n, _) => u64::try_from(*n).is_ok(),
                        _ => false,
                    };
                    if arg.mode != ParamMode::Read || !index {
                        self.error(
                            "VIEW_INDEX",
                            &f.name,
                            arg.span,
                            "a view index must be a u64 variable or literal".into(),
                            vec![],
                        );
                    }
                }
                return ret;
            }
        }
        let method = &method.to_string();
        let span = &span;
        let rty = if is_pipeline_method(method) {
            self.check_expr_or_pipeline(receiver, f, active_tier, env, None, in_contract)
        } else {
            self.check_expr(receiver, f, active_tier, env, None, in_contract)
        };
        if self.is_string(&rty) {
            return self.check_str_method(method, args, f, *span);
        }
        let resolved_rty = self.resolve_alias(&rty).clone();
        if let Some(elem) = pipeline_elem_ty(&resolved_rty) {
            if let Some(ty) = self.check_pipeline_method(
                &elem,
                method,
                args,
                *span,
                f,
                active_tier,
                env,
                in_contract,
            ) {
                return ty;
            }
        }
        let root_var = expr_root_var(receiver);
        let root_mut = root_var
            .as_deref()
            .and_then(|rv| env.get(rv))
            .map(|vi| vi.mutable)
            .unwrap_or(true);
        let recv_label = root_var.as_deref().unwrap_or("<expr>");

        if let TypeExpr::Named(ref n) = resolved_rty {
            // The embedded Bytes methods validate the complete input first.
            if n == "Vec<u8>"
                && args.is_empty()
                && matches!(
                    f.origin_module.as_deref(),
                    Some("<stdlib>/std_bytes" | "<stdlib>/std_json")
                )
                && f.params.first().is_some_and(|p| {
                    p.name == "self"
                        && matches!(
                            (method.as_str(), &p.mode),
                            ("__freeze_utf8", ParamMode::Take) | ("__copy_utf8", ParamMode::Read)
                        )
                })
            {
                return TypeExpr::Str;
            }

            let writes = self.check_instance_op(n, method, args.len(), f, *span);
            if writes {
                self.check_part_change(root_var.as_deref(), receiver, &rty, f, env, *span);
            }
            if writes && !root_mut {
                self.error(
                    "IMMUTABLE_MUTATION",
                    &f.name,
                    *span,
                    format!(
                        "cannot call mutating method '.{}' on {} inside immutable '{}'",
                        method, n, recv_label
                    ),
                    vec![format!("declare `mut {}`", recv_label)],
                );
            }

            if vec_elem_ty(n).is_some() {
                let vec = (receiver, n.as_str());
                self.check_vec_args(vec, method, args, f, active_tier, env, in_contract);
                return self.container_method_ty(n, method, &f.name, *span);
            }
            if let Some((kty, vty)) = parse_map_kv_tys(n) {
                self.check_map_args(method, args, (&kty, &vty), f, active_tier, env, in_contract);
                return self.container_method_ty(n, method, &f.name, *span);
            }
            if parse_channel_elem_ty(n).is_some() || n == "Tensor" || n == "StrBuf" {
                if let (Some(elem_ty), "send", [a]) =
                    (parse_channel_elem_ty(n), method.as_str(), args)
                {
                    let channel = expr_path(receiver);
                    self.check_sent(a, &elem_ty, &channel, f, active_tier, env, in_contract);
                } else if let Some(op) = builtins::lookup(n, method, false) {
                    self.check_op_args(op, args, f, active_tier, env, in_contract);
                }
                return self.container_method_ty(n, method, &f.name, *span);
            }
        }
        let receiver_named = match &resolved_rty {
            TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => Some(n.clone()),
            _ => None,
        };
        if let Some(ref tname) = receiver_named {
            if let Some(mf) = self
                .impl_methods
                .get(&(tname.clone(), method.clone()))
                .cloned()
            {
                let has_self = mf.params.first().is_some_and(|p| p.name == "self");
                if !has_self {
                    self.error(
                        "STATIC_METHOD_ON_INSTANCE",
                        &f.name,
                        *span,
                        format!(
                            "method '{}.{}' does not take `self` and must be called on type '{}'",
                            tname, method, tname
                        ),
                        vec![format!("call `{}.{}(...)` instead", tname, method)],
                    );
                } else if let Some(self_param) = mf.params.first() {
                    if self_param.mode == ParamMode::Mut {
                        let call = format!("{tname}.{method}");
                        let method = (receiver, call.as_str());
                        self.check_receiver_overlap(method, args, f, active_tier, env);
                        self.check_part_change(root_var.as_deref(), receiver, &rty, f, env, *span);
                    }
                    if self_param.mode == ParamMode::Mut && !root_mut {
                        self.error(
                            "IMMUTABLE_MUTATION",
                            &f.name,
                            *span,
                            format!(
                                "cannot call `mut self` method '{}.{}' on immutable '{}'",
                                tname, method, recv_label
                            ),
                            vec![format!("declare `mut {}`", recv_label)],
                        );
                    }
                    if self_param.mode == ParamMode::Take {
                        self.take_value(receiver, &resolved_rty, f, env, *span);
                    }
                }
                let expected_params = if has_self {
                    &mf.params[1..]
                } else {
                    &mf.params[..]
                };
                if mf.origin_module.as_deref() == Some("<stdlib>/std_result")
                    && mf.name == "unwrap_or"
                    && self.is_owned_heap_handle_ty(&mf.ret_ty)
                {
                    self.error(
                        "DROP_ALIAS",
                        &f.name,
                        *span,
                        format!(
                            "cannot move owned handle ({}) out of `{}` via `unwrap_or`; match and borrow the inner value instead",
                            mf.ret_ty.display(),
                            tname
                        ),
                        vec![],
                    );
                }
                let cname = format!("{}.{}", tname, method);
                return self.check_callable_invocation(
                    &cname,
                    &mf,
                    expected_params,
                    args,
                    *span,
                    f,
                    active_tier,
                    env,
                    in_contract,
                );
            }
        }
        for a in args {
            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
        }
        self.error(
            "UNKNOWN_METHOD",
            &f.name,
            *span,
            format!(
                "type '{}' has no method '{}'",
                resolved_rty.display(),
                method
            ),
            vec![],
        );
        TypeExpr::Unit
    }

    /// Checks the message `a` that goes into `channel`, which owns it from then on.
    #[allow(clippy::too_many_arguments)]
    fn check_sent(
        &mut self,
        a: &CallArg,
        elem_ty: &TypeExpr,
        channel: &str,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) {
        self.keep(&a.expr);
        let aty = self.check_expr(&a.expr, f, active_tier, env, Some(elem_ty), in_contract);
        if !self.type_assignable(&aty, elem_ty) {
            self.error(
                "TYPE_MISMATCH",
                &f.name,
                a.span,
                format!(
                    "Channel send type mismatch: expected {}, found {}",
                    elem_ty.display(),
                    aty.display()
                ),
                vec![],
            );
        }
        let root = expr_root_var(&a.expr);
        if !self.is_owned_heap_handle_ty(elem_ty) {
            if let (ParamMode::Take, Some(vn)) = (a.mode, root) {
                self.mark_var_moved(env, &vn, a.span.line);
            }
            return;
        }
        if !matches!(Self::peel_transparent_expr(&a.expr), Expr::Var(_, _))
            && self.expr_may_borrow_handle(&a.expr, env)
        {
            self.error(
                "MVS_MOVE_FROM_BORROW",
                &f.name,
                a.span,
                format!("cannot transfer ownership of borrowed container element into '{channel}'"),
                vec![],
            );
            return;
        }
        let Some(vn) = root else {
            return;
        };
        if a.mode != ParamMode::Take {
            self.error(
                "CONCURRENT_SEND_REQUIRES_TAKE",
                &f.name,
                a.span,
                format!(
                    "sending owned heap handle '{vn}' ({}) over '{channel}' requires explicit ownership transfer `take {vn}` (prevents cross-thread data race & double-free!)",
                    elem_ty.display()
                ),
                vec![format!("{channel}.send(take {vn})")],
            );
            return;
        }
        let not_owned = env.get(&vn).filter(|info| !self.is_owned(info));
        if let Some(ty_disp) = not_owned.map(|info| info.ty.display()) {
            self.error(
                "MVS_MOVE_FROM_BORROW",
                &f.name,
                a.span,
                format!(
                    "cannot transfer ownership via `take {vn}` into '{channel}' because '{vn}' is borrowed"
                ),
                vec![format!("accept parameter as `take {vn}: {ty_disp}`")],
            );
        } else {
            self.mark_var_moved(env, &vn, a.span.line);
        }
    }

    /// Refuses an operation that writes a number to each row of a column without a check, if the
    /// type of the column has a condition or is not a single value.
    fn check_column_write(
        &mut self,
        table: &str,
        method: &str,
        args: &[CallArg],
        f: &FnDef,
        span: Span,
    ) {
        let column = match (method, args.first().map(|a| &a.expr)) {
            ("fill_seq", _) => None,
            (
                "add_all" | "map_gpu" | "map_reduce_sum_gpu" | "gpu_apply" | "gpu_apply2",
                Some(Expr::Var(column, _)),
            ) => Some(column),
            _ => return,
        };
        let written = self.tables[table]
            .fields
            .iter()
            .filter(|field| column.is_none_or(|column| *column == field.name));
        let Some((name, ty)) = written
            .filter(|field| !self.takes_any_number(&field.ty))
            .map(|field| (field.name.clone(), field.ty.display()))
            .next()
        else {
            return;
        };
        let (rows, write) = match column {
            Some(_) => (
                format!("{table}.len()"),
                format!("{table}[i].{name} = value"),
            ),
            None => ("rows".into(), format!("{table}.insert(..)")),
        };
        self.error(
            "UNCHECKED_COLUMN_WRITE",
            &f.name,
            span,
            format!(
                "'{table}.{method}' writes to column '{name}' without a check that the value is right for {ty}"
            ),
            vec![format!(
                "write each row in a loop: `let mut i = 0; while i < {rows} {{ {write}; i += 1; }}`"
            )],
        );
    }

    fn takes_any_number(&self, ty: &TypeExpr) -> bool {
        let mut ty = unlabelled(ty);
        // A cycle of names is an error of its own.
        for _ in 0..=self.type_aliases.len() {
            let TypeExpr::Named(name) = &ty else { break };
            let Some(alias) = self.type_aliases.get(name) else {
                return matches!(name.as_str(), "u8" | "u16" | "u32" | "i32" | "f32");
            };
            if !matches!(alias.predicate, Expr::BoolLit(true, _)) {
                return false;
            }
            ty = unlabelled(&alias.base_ty);
        }
        !matches!(ty, TypeExpr::Typestate(..) | TypeExpr::Union(_))
    }
}

/// How the program names a variable or a field.
fn expr_path(e: &Expr) -> String {
    match e.transparent() {
        Expr::Var(name, _) => name.clone(),
        Expr::FieldAccess { expr, field, .. } => format!("{}.{field}", expr_path(expr)),
        _ => "<expr>".into(),
    }
}
