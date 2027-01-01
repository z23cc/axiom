use super::super::*;
use crate::opt::generic_types::unlabelled;
use crate::verify::expr_ty::{
    converts_to_elem, is_pipeline_method, pipeline_ty, vec_elem_arg, vec_elem_ty,
    view_projection_ty, view_receiver, wrong_elem,
};

pub(super) const SANITIZE: &str = "use `sanitize(...)` on the value first";
pub(super) const DECLASSIFY: &str = "use `audit declassify(...)` on the value first";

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
    ) -> Vec<TypeExpr> {
        let elem = vec_elem_ty(vec_ty);
        let op = self.types.instance_op(vec_ty, method);
        let mut types = Vec::new();
        for (nth, a) in args.iter().enumerate() {
            let elem = elem.as_ref().filter(|_| vec_elem_arg(method) == Some(nth));
            let index = (vec_ty == "Vec").then_some(&TypeExpr::U64);
            let expected = elem.or(index);
            let found = self.check_expr(&a.expr, f, active_tier, env, expected, in_contract);
            types.push(found.clone());
            let Some(elem) = elem else {
                if let Some(op) = op {
                    self.check_op_arg(op, nth, &a.expr, &found, f, env);
                }
                continue;
            };
            if elements::keeps_value(method) {
                self.keep_vec_element(&a.expr, elem, f, env, in_contract);
                self.check_byte_literal(&a.expr, vec_ty, f);
            }
            // Only `u64` is a guess, and what is made of it: `-x`, `[x]`. The native backends and the
            // interpreter refuse the wrong values among these.
            if Self::is_guessed_ty(&a.expr, &found, env) || Self::is_guess(vector, env) {
                continue;
            }
            let compares = method == "contains";
            if compares && self.is_signed_as_u64(&found, elem) {
                self.refuse_sign(&a.expr, ("i64", "u64"), f);
                continue;
            }
            if !compares && self.refuse_signed_elem(&a.expr, (vector, elem), &found, f, env) {
                continue;
            }
            if !self.vec_takes(&found, elem, compares)
                || !compares && self.loses_sign((vector, elem), &found, env)
            {
                self.refuse_elem((vector, vec_ty), &found, f, a.span);
            }
        }
        types
    }

    fn is_signed_as_u64(&self, found: &TypeExpr, elem: &TypeExpr) -> bool {
        let [found, elem] = [found, elem].map(|ty| {
            let ty = unlabelled(self.resolve_alias(ty));
            self.resolve_alias(&ty).clone()
        });
        (found, elem) == (TypeExpr::I64, TypeExpr::U64)
    }

    /// Whether a vector of `elem` takes a value of type `found`, or only compares with it.
    pub(super) fn vec_takes(&self, found: &TypeExpr, elem: &TypeExpr, compares: bool) -> bool {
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
            ty if vec_ty == "Vec" && !matches!(vector, Expr::VecLit { .. }) => {
                let elem = match ty {
                    TypeExpr::Typestate(name, _) => name.clone(),
                    ty => ty.display(),
                };
                match vector {
                    Expr::Var(name, _) if converts_to_elem(ty, &TypeExpr::U64) => {
                        format!(
                            "write the element type of '{name}': `let mut {name}: Vec<{elem}> = ...;`"
                        )
                    }
                    Expr::Var(name, _) => {
                        format!("make the vector with `let mut {name}: Vec<{elem}> = [];`")
                    }
                    _ => format!("give the vector the type `Vec<{elem}>`"),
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

    pub(super) fn check_op(
        &mut self,
        op: &builtins::Op,
        count: usize,
        columns: usize,
        f: &FnDef,
        span: Span,
    ) {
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
        if op.owner == "Console" && op.name == "print" {
            self.check_read_args("Console.print", args, f);
        }
        let mut types = Vec::new();
        let mut operands = Vec::new();
        for (nth, arg) in args.iter().enumerate() {
            let expected = op.param_ty(nth);
            let expected = expected.as_ref();
            let found = self.check_expr(&arg.expr, f, active_tier, env, expected, in_contract);
            self.check_op_arg(op, nth, &arg.expr, &found, f, env);
            operands.push(self.operand(&arg.expr, &found, arg.mode, env));
            types.push(found);
        }
        self.check_operands_stay(&operands, f);
        types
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
        if !matches!(op.effect, "" | builtins::TABLE) {
            let sink = format!("into {}.{}", op.display_owner(), op.name);
            if self.refuse_secret(found, &sink, f, arg.span()) {
                return;
            }
            if op.owner == "AuditLog" && self.types.has_tainted(found) {
                let message = format!("a Tainted value ({}) cannot go {sink}", found.display());
                let advice = vec![SANITIZE.into()];
                self.error(
                    "INFO_FLOW_TAINTED_SINK",
                    &f.name,
                    arg.span(),
                    message,
                    advice,
                );
                return;
            }
        }
        if op.owner == "Console" && op.name == "print" {
            self.refuse_no_text(found, f, arg.span());
        }
        let Some(expected) = op.param_ty(nth) else {
            return;
        };
        let mut value = self.resolve_alias(found).clone();
        if let (true, TypeExpr::Tainted(text)) = (builtins::is_text_module(op.owner), &value) {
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
            _ => (self.take_out_advice(&value, Some(&expected)))
                .unwrap_or_else(|| format!("use a value of type {}", expected.display())),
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
        if let Some(op) = self.types.instance_op(owner, method) {
            self.check_op(op, count, 0, f, span);
            // `set`, `remove` and `clear` drop values of a map.
            if op.mutates
                && op.name != "reserve"
                && let Some((_, value)) = parse_map_kv_tys(owner)
            {
                self.require_drop_effects(&value, f, span);
            }
            op.mutates
        } else {
            false
        }
    }

    /// Refuses the call of `method` on a value whose type comes from a parameter of a closure in a
    /// variable. Returns the type that such a value has here.
    fn unknown_closure_type(&mut self, method: &str, f: &FnDef, span: Span) -> TypeExpr {
        let code = "CANNOT_INFER_TYPE";
        let is_known = |d: &Diagnostic| d.code == code && (d.line, d.col) == (span.line, span.col);
        if !self.diagnostics.iter().any(is_known) {
            let method = source_method(method);
            let message = format!(
                "write the parameter type: `.{method}` needs it, and nothing gives the type of this closure parameter"
            );
            let advice = "write a function instead, such as `fn f(x: str) -> u64 { x.len() }`, or \
                          give the closure directly to a function with a parameter such as \
                          `f: fn(str) -> u64`";
            self.error(code, &f.name, span, message, vec![advice.into()]);
        }
        TypeExpr::U64
    }

    fn check_str_method(
        &mut self,
        text: &TypeExpr,
        method: &str,
        args: &[CallArg],
        f: &FnDef,
        span: Span,
    ) -> TypeExpr {
        let errors = self.diagnostics.len();
        self.check_instance_op("str", method, args.len(), f, span);
        if method != "len"
            && errors == self.diagnostics.len()
            && self.types.instance_op("str", method).is_some()
        {
            // `opt::shorthand` has replaced every other call of a method of a text.
            let helper = crate::opt::shorthand::helper_of(method);
            let is_missing = |name| !self.fns.contains_key(&format!("__axiom_str_{name}"));
            if helper.is_some_and(is_missing) {
                self.hidden_option(method, &f.name, span);
            } else {
                self.error(
                    "CANNOT_INFER_TYPE",
                    &f.name,
                    span,
                    format!("the type of the value before `.{method}` is not known at this point"),
                    vec!["give the variable a type: `let text: str = ...`".into()],
                );
            }
        }
        let ret = self.container_method_ty(("str", &[]), method, &f.name, span);
        if self.in_contract {
            return ret;
        }
        let ret = self.types.text_result(ret, std::slice::from_ref(text));
        self.types.depends_on(ret, [text])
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

        // The text that `Fs.__read_text` gives has no taint, so only the library can call it.
        let of_library = f
            .origin_module
            .as_deref()
            .is_some_and(|origin| origin.starts_with("<stdlib>/"));
        let op = builtins::lookup(receiver, method, true)
            .filter(|op| of_library || !op.name.starts_with("__"));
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
            "Str" | builtins::TEXT if !self.in_contract => {
                self.types.text_result(builtin_ty, &found)
            }
            "Range" if method == "new" && args.len() == 2 => {
                let [start, end] = [&args[0].expr, &args[1].expr];
                pipeline_ty(&self.check_range(start, end, f, active_tier, env, in_contract))
            }
            _ if op.is_some() => {
                if let TypeExpr::Named(name) = &builtin_ty
                    && parse_map_kv_tys(name).is_some()
                {
                    // The builtin result normalizes Map<u64,u64> to Map. Only
                    // a bare constructor can take its types from the context.
                    let expected = if receiver == "Map" { expected } else { None };
                    return self.new_map_ty(name, method, expected, f, *span);
                }
                if let (TypeExpr::Named(base), Some(TypeExpr::Named(n))) = (&builtin_ty, expected)
                    && matches!(base.as_str(), "Vec" | "Channel")
                    && n.split_once('<').is_some_and(|(prefix, _)| prefix == base)
                {
                    return TypeExpr::Named(n.clone());
                }
                builtin_ty
            }
            other => {
                if let Some(mf) = self
                    .impl_methods
                    .get(&(other.to_string(), method.clone()))
                    .cloned()
                    && mf.params.first().is_none_or(|p| p.name != "self")
                {
                    if env.contains_key(other) {
                        self.error(
                                "AMBIGUOUS_CALL",
                                &f.name,
                                *span,
                                format!("`{other}.{method}` names an associated function but `{other}` is also a local binding"),
                                vec![format!("rename the local binding `{other}` and use the new name for instance calls")],
                            );
                        // Keep downstream field and method checks on the declared type.
                        return mf.ret_ty;
                    }
                    let cname = format!("{}.{}", other, method);
                    return self.check_callable_invocation(
                        &cname,
                        &mf,
                        None,
                        &mf.params,
                        args,
                        *span,
                        f,
                        active_tier,
                        env,
                        in_contract,
                    );
                }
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
                    if !self.refuse_expired_element(other, vinfo.binding_id, f, *span)
                        && vinfo.moved
                        && !in_contract
                    {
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
                    self.note_method((other, &vinfo), method, args, env, *span);
                    if self.is_string(&vinfo.ty) {
                        return self.check_str_method(&vinfo.ty, method, args, f, *span);
                    }

                    let resolved = self.resolve_alias(&vinfo.ty).clone();
                    if let TypeExpr::Named(n) = &resolved {
                        if let Some(elem) =
                            self.types
                                .pipeline_method_elem(&resolved, None, method, &|_| None)
                            && let Some(ty) = self.check_pipeline_method(
                                &elem,
                                method,
                                args,
                                *span,
                                f,
                                active_tier,
                                env,
                                in_contract,
                            )
                        {
                            return ty;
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
                            let gets = self.check_vec_args(
                                (&vector, n),
                                method,
                                args,
                                f,
                                active_tier,
                                env,
                                in_contract,
                            );
                            return self.container_method_ty((n, &gets), method, &f.name, *span);
                        }
                        if let Some((k, v)) = parse_map_kv_tys(n) {
                            let gets = self.check_map_args(
                                method,
                                args,
                                (&k, &v),
                                f,
                                active_tier,
                                env,
                                in_contract,
                            );
                            return self.container_method_ty((n, &gets), method, &f.name, *span);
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
                            return self.container_method_ty((n, &[]), method, &f.name, *span);
                        }
                    }
                    // Trait-bounded generic type parameter method call (`fn f<T: Area>(x: T) { x.area() }`)
                    if let TypeExpr::Named(ref tp) = vinfo.ty
                        && self.active_type_params.contains(tp)
                    {
                        let bounds = self.active_type_bounds.get(tp).cloned().unwrap_or_default();
                        let mut found_sig = None;
                        for tr_name in &bounds {
                            if let Some(tr_def) = self.traits.get(tr_name)
                                && let Some(msig) =
                                    tr_def.methods.iter().find(|m| m.name == *method)
                            {
                                found_sig = Some(msig.clone());
                                break;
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
                                        self.take_out_advice(&aty, Some(&pty))
                                            .into_iter()
                                            .collect(),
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
                    let resolved_recv_ty = self.resolve_alias(&vinfo.ty).clone();
                    let receiver_named = match &resolved_recv_ty {
                        TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => Some(n.clone()),
                        _ => None,
                    };
                    if let Some(ref tname) = receiver_named
                        && let Some(mf) = self
                            .impl_methods
                            .get(&(tname.clone(), method.clone()))
                            .cloned()
                    {
                        let receiver = Expr::Var(other.to_string(), *span);
                        let receiver = (&receiver, &vinfo.ty);
                        return self.check_own_method(
                            (tname, &mf),
                            receiver,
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
                    self.note_performed(other, None);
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
                        let mut operands = Vec::new();
                        for (arg, param) in args.iter().zip(op.params.iter()) {
                            let aty = self.check_expr(
                                &arg.expr,
                                f,
                                active_tier,
                                env,
                                Some(&param.ty),
                                in_contract,
                            );
                            operands.push(self.lend_operand(arg, &aty, f, env));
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
                                    self.take_out_advice(&aty, Some(&param.ty))
                                        .into_iter()
                                        .collect(),
                                );
                            }
                        }
                        self.check_operands_stay_during(&[other.to_string()], &operands, f);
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
                } else if let Some(def) = self.tables.get(other).cloned() {
                    self.check_table_call(
                        &def,
                        method,
                        args,
                        *span,
                        f,
                        active_tier,
                        env,
                        in_contract,
                    )
                } else if env.get(other).is_some_and(|var| var.guessed) {
                    self.unknown_closure_type(method, f, *span)
                } else if let Some((ty, advice)) = env
                    .get(other)
                    .and_then(|var| Some((&var.ty, self.take_out_advice(&var.ty, None)?)))
                {
                    let message = format!("type '{}' has no method '{method}'", ty.display());
                    self.error("UNKNOWN_METHOD", &f.name, *span, message, vec![advice]);
                    TypeExpr::Unit
                } else if let Some(var) = env.get(other) {
                    let ty = self.resolve_alias(&var.ty).display();
                    let message = format!("type '{ty}' has no method '{method}'");
                    let advice = habits::method(&ty, method).map(Into::into);
                    let advice = advice.into_iter().collect();
                    self.error("UNKNOWN_METHOD", &f.name, *span, message, advice);
                    TypeExpr::Unit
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
        if let Some(name) = view_receiver(receiver, method, args)
            && let Some(ret) = env
                .get(name)
                .and_then(|v| view_projection_ty(&self.types, &v.ty, method))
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
                    Expr::Var(x, _) => env
                        .get(x)
                        .is_some_and(|v| self.types.without_aliases(&v.ty) == TypeExpr::U64),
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
        let rty = if is_pipeline_method(method) {
            self.check_expr_or_pipeline(receiver, f, active_tier, env, None, in_contract)
        } else {
            self.check_expr(receiver, f, active_tier, env, None, in_contract)
        };
        let held = (!self.takes_self(&rty, method))
            .then(|| self.operand(receiver, &rty, ParamMode::Read, env));
        let ty = self.check_method_of(
            (receiver, rty.clone()),
            method,
            args,
            span,
            f,
            active_tier,
            env,
            in_contract,
        );
        self.check_operands_stay(held.as_slice(), f);
        self.change_by_method(receiver, &rty, method, span, env);
        ty
    }

    /// Checks `method` on `receiver`, which was checked and has the type `rty`.
    #[allow(clippy::too_many_arguments)]
    fn check_method_of(
        &mut self,
        (receiver, rty): (&Expr, TypeExpr),
        method: &str,
        args: &[CallArg],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> TypeExpr {
        let method = &method.to_string();
        let span = &span;
        // `opt::shorthand` has replaced it for a vector and a map.
        if crate::opt::shorthand::element_method(method).is_some() {
            for a in args {
                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
            }
            self.error(
                "NOT_INDEXABLE",
                &f.name,
                *span,
                format!("`[]` needs a vector or a map here, found {}", rty.display()),
                vec!["put the value in a variable with a type first".into()],
            );
            return TypeExpr::Unit;
        }
        if self.is_string(&rty) {
            return self.check_str_method(&rty, method, args, f, *span);
        }
        let resolved_rty = self.resolve_alias(&rty).clone();
        if let Some(elem) =
            self.types
                .pipeline_method_elem(&resolved_rty, Some(receiver), method, &|name| {
                    env.get(name).map(|v| Some(v.ty.clone()))
                })
            && let Some(ty) = self.check_pipeline_method(
                &elem,
                method,
                args,
                *span,
                f,
                active_tier,
                env,
                in_contract,
            )
        {
            return ty;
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
                let changed = (root_var.as_deref(), How::Changes);
                self.check_part_change(changed, receiver, &rty, f, env, *span);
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
                let gets = self.check_vec_args(vec, method, args, f, active_tier, env, in_contract);
                return self.container_method_ty((n, &gets), method, &f.name, *span);
            }
            if let Some((kty, vty)) = parse_map_kv_tys(n) {
                let types = (&kty, &vty);
                let gets =
                    self.check_map_args(method, args, types, f, active_tier, env, in_contract);
                return self.container_method_ty((n, &gets), method, &f.name, *span);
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
                return self.container_method_ty((n, &[]), method, &f.name, *span);
            }
        }
        let receiver_named = match &resolved_rty {
            TypeExpr::Named(n) | TypeExpr::Typestate(n, _) => Some(n.clone()),
            _ => None,
        };
        if let Some(ref tname) = receiver_named
            && let Some(mf) = self
                .impl_methods
                .get(&(tname.clone(), method.clone()))
                .cloned()
        {
            return self.check_own_method(
                (tname, &mf),
                (receiver, &rty),
                args,
                *span,
                f,
                active_tier,
                env,
                in_contract,
            );
        }
        for a in args {
            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
        }
        if matches!(resolved_rty, TypeExpr::U64 | TypeExpr::I64) && Self::is_guess(receiver, env) {
            return self.unknown_closure_type(method, f, *span);
        }
        self.error(
            "UNKNOWN_METHOD",
            &f.name,
            *span,
            format!(
                "type '{}' has no method '{}'",
                resolved_rty.display(),
                source_method(method)
            ),
            self.take_out_advice(&resolved_rty, None)
                .or_else(|| habits::method(&resolved_rty.display(), method).map(Into::into))
                .into_iter()
                .collect(),
        );
        TypeExpr::Unit
    }

    /// Checks the call of `callee`, a method that the program defines for the type `owner`.
    #[allow(clippy::too_many_arguments)]
    fn check_own_method(
        &mut self,
        (owner, callee): (&str, &FnDef),
        (receiver, receiver_ty): (&Expr, &TypeExpr),
        args: &[CallArg],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> TypeExpr {
        let method = &callee.name;
        let name = format!("{owner}.{method}");
        let root = expr_root_var(receiver);
        let this = callee.params.first().filter(|param| param.name == "self");
        match this.map(|param| &param.mode) {
            None => self.error(
                "STATIC_METHOD_ON_INSTANCE",
                &f.name,
                span,
                format!(
                    "method '{name}' does not take `self` and must be called on type '{owner}'"
                ),
                vec![format!("call `{name}(...)` instead")],
            ),
            Some(ParamMode::Read) => {}
            Some(ParamMode::Mut) => {
                let changed = (root.as_deref(), How::Changes);
                self.check_part_change(changed, receiver, receiver_ty, f, env, span);
                let var = root.as_ref().and_then(|root| Some((root, env.get(root)?)));
                if let Some((root, _)) = var.filter(|(_, var)| !var.mutable) {
                    self.error(
                        "IMMUTABLE_MUTATION",
                        &f.name,
                        span,
                        format!("cannot call `mut self` method '{name}' on immutable '{root}'"),
                        vec![format!("declare `mut {root}`")],
                    );
                }
            }
            Some(ParamMode::Take) => {
                let goes = Goes::To("into a method with `take self`");
                self.take_operand(receiver, receiver_ty, goes, f, env);
            }
        }
        if callee.origin_module.as_deref() == Some("<stdlib>/std_result")
            && callee.name == "unwrap_or"
            && self.is_owned_heap_handle_ty(&callee.ret_ty)
        {
            self.error(
                "DROP_ALIAS",
                &f.name,
                span,
                format!(
                    "cannot move owned handle ({}) out of `{owner}` via `unwrap_or`; match and borrow the inner value instead",
                    callee.ret_ty.display(),
                ),
                vec![],
            );
        }
        if callee.origin_module.as_deref() == Some("<stdlib>/std_bytes")
            && callee.name == "find_byte"
            && let Some(Expr::IntLit(n, at)) = args.first().map(|arg| &arg.expr)
            && let Some((message, suggestion)) = crate::opt::shorthand::no_byte(*n)
        {
            self.error("BYTE_RANGE", &f.name, *at, message, vec![suggestion]);
        }
        let mode = this.map_or(ParamMode::Read, |param| param.mode);
        let operand = this.map(|_| self.operand_roots(receiver, receiver_ty, mode, env));
        let result = self.check_callable_invocation(
            &name,
            callee,
            operand.as_ref(),
            &callee.params[usize::from(this.is_some())..],
            args,
            span,
            f,
            active_tier,
            env,
            in_contract,
        );
        if mode == ParamMode::Mut {
            let what = format!("{}.{method}", fmt::format_expr(receiver));
            self.change_container(receiver, Does::All, &what, span, env);
        }
        result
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
        let place = format!("into '{channel}'");
        let goes = Goes::To(&place);
        if a.mode == ParamMode::Take {
            self.take_operand(&a.expr, elem_ty, goes, f, env);
            return;
        }
        let owner = self.owner(&a.expr, env);
        if let (Owner::Variable(vn, _), true) = (owner, self.is_owned_heap_handle_ty(elem_ty)) {
            self.error_with_fix(
                "CONCURRENT_SEND_REQUIRES_TAKE",
                &f.name,
                a.span,
                format!(
                    "sending owned heap handle '{vn}' ({}) over '{channel}' requires explicit ownership transfer `take {vn}` (prevents cross-thread data race & double-free!)",
                    elem_ty.display()
                ),
                vec![format!("{channel}.send(take {vn})")],
                Some(if a.mode == ParamMode::Read {
                    crate::parser::QuickFix::insert(a.span, "take ")
                } else {
                    crate::parser::QuickFix {span:a.span, replacement:"take".into()}
                }),
            );
            return;
        }
        self.check_gives(&a.expr, elem_ty, goes, f, env);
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
