use super::super::*;
use crate::opt::generic_types::unlabelled;
use crate::verify::expr_ty::{
    builtin_method_ty, converts_to_elem, is_pipeline_method, pipeline_elem_ty, pipeline_ty,
    table_method_ty, vec_elem_arg, vec_elem_ty, view_projection_ty, view_receiver, wrong_elem,
};

// A checked and an unchecked store have the same effect on a borrowed value.
fn mutates_vector(method: &str) -> bool {
    matches!(
        method,
        "push" | "set" | "set_unchecked" | "pop" | "reserve" | "sort" | "reverse" | "clear"
    )
}

fn mutates_tensor(method: &str) -> bool {
    matches!(method, "set" | "sgd_step")
}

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
        // `vec_elem_ty` has its own names for some scalar types.
        let elem = vec_elem_ty(vec_ty).map(|elem| TypeExpr::parse(&elem.display()));
        for (nth, a) in args.iter().enumerate() {
            let elem = elem.as_ref().filter(|_| vec_elem_arg(method) == Some(nth));
            let index = (vec_ty == "Vec").then_some(&TypeExpr::U64);
            let expected = elem.or(index);
            let found = self.check_expr(&a.expr, f, active_tier, env, expected, in_contract);
            let Some(elem) = elem else { continue };
            // Only `u64` is a guess, and what is made of it: `-x`, `[x]`. The native backends and the
            // interpreter refuse the wrong values among these.
            let found_guess = matches!(found, TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Named(_))
                && Self::is_guess(&a.expr, env);
            if found_guess || Self::is_guess(vector, env) {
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
            TypeExpr::Tainted(_) => "use `sanitize(...)` on the value first".into(),
            TypeExpr::Secret(..) => "use `audit declassify(...)` on the value first".into(),
            TypeExpr::Unit => "put a value in the vector".into(),
            ty if vec_ty == "Vec" && !converts_to_elem(ty, &TypeExpr::U64) => {
                let elem = match ty {
                    TypeExpr::Typestate(name, _) => name.clone(),
                    ty => ty.display(),
                };
                let is_native =
                    matches!(ty, TypeExpr::Str | TypeExpr::F64) || self.structs.contains_key(&elem);
                let limit = if is_native {
                    ""
                } else {
                    " (only the interpreter runs this vector so far)"
                };
                match vector {
                    Expr::Var(name, _) => {
                        format!("make the vector with `let mut {name} = Vec<{elem}>.new();`{limit}")
                    }
                    _ => format!("make the vector with `Vec<{elem}>.new()`{limit}"),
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

    fn check_str_method(
        &mut self,
        method: &str,
        args: &[CallArg],
        f: &FnDef,
        span: Span,
    ) -> TypeExpr {
        let ty = self.container_method_ty("str", method, &f.name, span);
        if ty != TypeExpr::Unit && !args.is_empty() {
            self.error(
                "ARG_COUNT_MISMATCH",
                &f.name,
                span,
                format!("str.{method} expects 0 arguments, found {}", args.len()),
                vec![],
            );
        }
        ty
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
        if let Some(g) = &mut self.purity {
            if matches!(
                receiver.as_str(),
                "Time" | "Gpu" | "Task" | "Channel" | "Mem" | "Arena" | "Tensor"
            ) || receiver.starts_with("Channel<")
            {
                g.effect(receiver, *span);
            }
        }
        if matches!(
            receiver.as_str(),
            "Time" | "Gpu" | "Task" | "Channel" | "Mem" | "Arena"
        ) || receiver.starts_with("Channel<")
        {
            self.contract_effect(&format!("uses `{receiver}`"), f, *span);
        }
        // Built-in system effects & table operations!
        let builtin_ty = builtin_method_ty(receiver, method).unwrap_or(TypeExpr::Unit);
        match receiver.as_str() {
            "U64" | "I64" if method == "from_bits" => {
                let input = if builtin_ty == TypeExpr::U64 {
                    TypeExpr::I64
                } else {
                    TypeExpr::U64
                };
                if args.len() != 1 {
                    self.error(
                        "ARG_COUNT_MISMATCH",
                        &f.name,
                        *span,
                        format!(
                            "{receiver}.from_bits expects one argument, got {}",
                            args.len()
                        ),
                        vec![],
                    );
                }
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
            "Clock" => {
                self.require_effect("Clock", f, *span);
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                TypeExpr::U64
            }
            "Rand" => {
                self.require_effect("Rand", f, *span);
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                TypeExpr::U64
            }
            "Net" => {
                self.require_effect("Net", f, *span);
                for a in args {
                    let aty = self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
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
            "Str" => {
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                builtin_ty
            }
            "Time" => {
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                TypeExpr::U64
            }
            "Fs" => {
                self.require_effect("Fs", f, *span);
                for a in args {
                    let aty = self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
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
            "Io" => {
                self.require_effect("Io", f, *span);
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                builtin_ty
            }
            "Out" => {
                self.require_effect("Out", f, *span);
                for a in args {
                    let aty = self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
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
            "Console" | "AuditLog" => {
                self.require_effect(receiver, f, *span);
                for a in args {
                    let aty = self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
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
                if receiver == "AuditLog" {
                    TypeExpr::U64
                } else {
                    TypeExpr::Unit
                }
            }
            "Gpu" => {
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                builtin_ty
            }
            "Vec" => {
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                match method.as_str() {
                    "new_f64" | "with_capacity_f64" => TypeExpr::Named("Vec<f64>".into()),
                    "new_str" | "with_capacity_str" => TypeExpr::Named("Vec<str>".into()),
                    "new_u8" | "with_capacity_u8" => TypeExpr::Named("Vec<u8>".into()),
                    "new_f32" | "with_capacity_f32" => TypeExpr::Named("Vec<f32>".into()),
                    _ => {
                        if let Some(TypeExpr::Named(n)) = expected {
                            if n.starts_with("Vec<") && n.ends_with('>') {
                                return TypeExpr::Named(n.clone());
                            }
                        }
                        TypeExpr::Named("Vec".into())
                    }
                }
            }
            "Map" | "StrMap" => {
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                self.new_map_ty(receiver, method, expected, f, *span)
            }
            "Channel" => {
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                if let Some(TypeExpr::Named(n)) = expected {
                    if n.starts_with("Channel<") {
                        return TypeExpr::Named(n.clone());
                    }
                }
                TypeExpr::Named("Channel".into())
            }
            "Task" => {
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                match method.as_str() {
                    "join_all" => TypeExpr::Unit,
                    _ => {
                        self.error(
                            "UNKNOWN_METHOD",
                            &f.name,
                            *span,
                            format!("Task has no method '{}'", method),
                            vec![],
                        );
                        TypeExpr::Unit
                    }
                }
            }
            "Tensor" => {
                if method == "load_gguf" {
                    self.require_effect("Fs", f, *span);
                }
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                TypeExpr::Named("Tensor".into())
            }
            "Range" if method == "new" && args.len() == 2 => {
                let [start, end] = [&args[0].expr, &args[1].expr];
                pipeline_ty(&self.check_range(start, end, f, active_tier, env, in_contract))
            }
            "StrBuf" => {
                for a in args {
                    self.check_expr(
                        &a.expr,
                        f,
                        active_tier,
                        env,
                        Some(&TypeExpr::U64),
                        in_contract,
                    );
                }
                TypeExpr::Named("StrBuf".into())
            }
            "Arena" | "Mem" => {
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                TypeExpr::U64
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
                    if method == "__drop" {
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
                    let vector = Expr::Var(other.to_string(), *span);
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
                        let vec = (&vector, "Vec");
                        self.check_vec_args(vec, method, args, f, active_tier, env, in_contract);
                        if mutates_vector(method) && !vinfo.mutable {
                            self.error(
                                "IMMUTABLE_MUTATION",
                                &f.name,
                                *span,
                                format!(
                                    "cannot call mutating method '{}.{}' on immutable Vec",
                                    other, method
                                ),
                                vec![format!("declare `let mut {} = Vec.new();`", other)],
                            );
                        }
                        return self.container_method_ty("Vec", method, &f.name, *span);
                    }
                    if vinfo.ty == TypeExpr::Named("Vec<f64>".into()) {
                        let vec = (&vector, "Vec<f64>");
                        self.check_vec_args(vec, method, args, f, active_tier, env, in_contract);
                        if mutates_vector(method) && !vinfo.mutable {
                            self.error(
                                "IMMUTABLE_MUTATION",
                                &f.name,
                                *span,
                                format!(
                                    "cannot call mutating method '{}.{}' on immutable Vec<f64>",
                                    other, method
                                ),
                                vec![format!("declare `let mut {} = Vec.new_f64();`", other)],
                            );
                        }
                        return self.container_method_ty("Vec<f64>", method, &f.name, *span);
                    }
                    if vinfo.ty == TypeExpr::Named("Vec<str>".into()) {
                        let vec = (&vector, "Vec<str>");
                        self.check_vec_args(vec, method, args, f, active_tier, env, in_contract);
                        if mutates_vector(method) && !vinfo.mutable {
                            self.error(
                                "IMMUTABLE_MUTATION",
                                &f.name,
                                *span,
                                format!(
                                    "cannot call mutating method '{}.{}' on immutable Vec<str>",
                                    other, method
                                ),
                                vec![format!("declare `let mut {} = Vec.new_str();`", other)],
                            );
                        }
                        return self.container_method_ty("Vec<str>", method, &f.name, *span);
                    }
                    if vinfo.ty == TypeExpr::Named("Vec<u8>".into()) {
                        let vec = (&vector, "Vec<u8>");
                        self.check_vec_args(vec, method, args, f, active_tier, env, in_contract);
                        if mutates_vector(method) && !vinfo.mutable {
                            self.error(
                                "IMMUTABLE_MUTATION",
                                &f.name,
                                *span,
                                format!(
                                    "cannot call mutating method '{}.{}' on immutable Vec<u8>",
                                    other, method
                                ),
                                vec![format!("declare `let mut {} = Vec<u8>.new();`", other)],
                            );
                        }
                        return self.container_method_ty("Vec<u8>", method, &f.name, *span);
                    }
                    if vinfo.ty == TypeExpr::Named("Vec<f32>".into()) {
                        let vec = (&vector, "Vec<f32>");
                        self.check_vec_args(vec, method, args, f, active_tier, env, in_contract);
                        if mutates_vector(method) && !vinfo.mutable {
                            self.error(
                                "IMMUTABLE_MUTATION",
                                &f.name,
                                *span,
                                format!(
                                    "cannot call mutating method '{}.{}' on immutable Vec<f32>",
                                    other, method
                                ),
                                vec![format!("declare `let mut {} = Vec<f32>.new();`", other)],
                            );
                        }
                        return self.container_method_ty("Vec<f32>", method, &f.name, *span);
                    }
                    if let TypeExpr::Named(ref vn) = vinfo.ty {
                        if vn.starts_with("Vec<")
                            && vn.ends_with('>')
                            && vn != "Vec<f64>"
                            && vn != "Vec<str>"
                            && vn != "Vec<u8>"
                            && vn != "Vec<f32>"
                        {
                            let vec = (&vector, vn.as_str());
                            self.check_vec_args(
                                vec,
                                method,
                                args,
                                f,
                                active_tier,
                                env,
                                in_contract,
                            );
                            if mutates_vector(method) && !vinfo.mutable {
                                self.error(
                                    "IMMUTABLE_MUTATION",
                                    &f.name,
                                    *span,
                                    format!(
                                        "cannot call mutating method '{}.{}' on immutable {}",
                                        other, method, vn
                                    ),
                                    vec![format!("declare `let mut {} = ...;`", other)],
                                );
                            }
                            return self.container_method_ty(vn, method, &f.name, *span);
                        }
                    }
                    if let TypeExpr::Named(ref mn) = vinfo.ty {
                        if let Some((kty, vty)) = parse_map_kv_tys(mn) {
                            self.check_map_args(
                                method,
                                args,
                                (&kty, &vty),
                                f,
                                active_tier,
                                env,
                                in_contract,
                            );
                            if matches!(method.as_str(), "set" | "remove" | "reserve" | "clear")
                                && !vinfo.mutable
                            {
                                self.error(
                                    "IMMUTABLE_MUTATION",
                                    &f.name,
                                    *span,
                                    format!(
                                        "cannot call mutating method '{}.{}' on immutable {}",
                                        other, method, mn
                                    ),
                                    vec![format!("declare `let mut {} = {}.new();`", other, mn)],
                                );
                            }
                            return self.container_method_ty(mn, method, &f.name, *span);
                        }
                    }
                    if let TypeExpr::Named(ref cn) = vinfo.ty {
                        if let Some(elem_ty) = parse_channel_elem_ty(cn) {
                            if let Some(g) = &mut self.purity {
                                g.effect("Channel", *span);
                            }
                            if method != "len" {
                                self.contract_effect("uses a channel", f, *span);
                            }
                            if method == "send" {
                                if let Some(a) = args.first() {
                                    self.check_sent(
                                        a,
                                        &elem_ty,
                                        other,
                                        f,
                                        active_tier,
                                        env,
                                        in_contract,
                                    );
                                }
                            } else {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        None,
                                        in_contract,
                                    );
                                }
                            }
                            return self.container_method_ty(cn, method, &f.name, *span);
                        }
                    }
                    if vinfo.ty == TypeExpr::Named("Tensor".into()) {
                        if let Some(g) = &mut self.purity {
                            g.effect("Tensor", *span);
                        }
                        if mutates_tensor(method) && !vinfo.mutable {
                            self.contract_effect(&format!("changes '{other}'"), f, *span);
                        }
                        if method == "save_gguf" {
                            self.require_effect("Fs", f, *span);
                        }
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        return self.container_method_ty("Tensor", method, &f.name, *span);
                    }
                    if vinfo.ty == TypeExpr::Named("StrBuf".into()) {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        if matches!(
                            method.as_str(),
                            "push_str" | "push_slice" | "push_byte" | "push_u64" | "clear"
                        ) && !vinfo.mutable
                        {
                            self.error(
                                "IMMUTABLE_MUTATION",
                                &f.name,
                                *span,
                                format!(
                                    "cannot call mutating method '{}.{}' on immutable StrBuf",
                                    other, method
                                ),
                                vec![format!("declare `let mut {} = StrBuf.new();`", other)],
                            );
                        }
                        return self.container_method_ty("StrBuf", method, &f.name, *span);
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
                                if let Some(g) = &mut self.purity {
                                    g.effect(
                                        &format!("unresolved trait call {tp}.{method}"),
                                        *span,
                                    );
                                }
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
                                    self.check_mut_receiver(Some(other), &mf, args, f, env, *span);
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
                                    if !vinfo.owned && self.is_owned_heap_handle_ty(&vinfo.ty) {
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
                    self.check_effect_and_tier_for_table(other, f, active_tier, *span);
                    self.check_contract_table_call(other, method, f, *span);
                    let is_col_op = matches!(
                        method.as_str(),
                        "sum"
                            | "add_all"
                            | "map_gpu"
                            | "map_reduce_sum_gpu"
                            | "gpu_apply"
                            | "gpu_apply2"
                    );
                    for (aidx, a) in args.iter().enumerate() {
                        if is_col_op && (aidx == 0 || (method == "gpu_apply2" && aidx == 1)) {
                            if let Expr::Var(col_name, cspan) = &a.expr {
                                let _ = self.lookup_table_field(other, col_name, &f.name, *cspan);
                                continue;
                            }
                        }
                        if (method == "gpu_apply" && aidx == 1)
                            || (method == "gpu_apply2" && aidx == 2)
                        {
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
                    table_method_ty(other, method)
                } else if other.starts_with("Vec<")
                    && other.ends_with('>')
                    && (method == "new" || method == "with_capacity")
                {
                    for a in args {
                        self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                    }
                    let inner = &other[4..other.len() - 1];
                    if inner == "u64" {
                        TypeExpr::Named("Vec".into())
                    } else {
                        TypeExpr::Named(other.to_string())
                    }
                } else if other.starts_with("Channel<") && other.ends_with('>') && method == "new" {
                    for a in args {
                        self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                    }
                    let inner = &other[8..other.len() - 1];
                    if inner == "u64" {
                        TypeExpr::Named("Channel".into())
                    } else {
                        TypeExpr::Named(other.to_string())
                    }
                } else if other.starts_with("Map<")
                    && other.ends_with('>')
                    && matches!(method.as_str(), "new" | "with_capacity")
                {
                    for a in args {
                        self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                    }
                    self.new_map_ty(other, method, expected, f, *span)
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
                && f.origin_module.as_deref() == Some("<stdlib>/std_bytes")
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
            let writes = if n == "StrBuf" {
                matches!(
                    method.as_str(),
                    "push_str" | "push_slice" | "push_byte" | "push_u64" | "clear"
                )
            } else if n == "Vec" || n.starts_with("Vec<") {
                mutates_vector(method)
            } else {
                matches!(method.as_str(), "set" | "remove" | "reserve" | "clear")
                    && parse_map_kv_tys(n).is_some()
            };
            // A container read such as v.get(i) borrows storage without a named root.
            if writes && root_var.is_none() && self.expr_may_borrow_handle(receiver, env) {
                if let Some(graph) = &mut self.purity {
                    graph.effect("write through borrowed container", *span);
                }
            }
            if writes && root_var.is_none() {
                self.check_contract_element(receiver, f, env, *span);
            }
            if n == "Vec" {
                let vec = (receiver, "Vec");
                self.check_vec_args(vec, method, args, f, active_tier, env, in_contract);
                if writes && !root_mut {
                    self.error(
                        "IMMUTABLE_MUTATION",
                        &f.name,
                        *span,
                        format!(
                            "cannot call mutating method '.{}' on Vec inside immutable '{}'",
                            method, recv_label
                        ),
                        vec![format!("declare `mut {}`", recv_label)],
                    );
                }
                return self.container_method_ty("Vec", method, &f.name, *span);
            }
            if n == "Vec<f64>" || n == "Vec<str>" || (n.starts_with("Vec<") && n.ends_with('>')) {
                let vec = (receiver, n.as_str());
                self.check_vec_args(vec, method, args, f, active_tier, env, in_contract);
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
                return self.container_method_ty(n, method, &f.name, *span);
            }
            if let Some((kty, vty)) = parse_map_kv_tys(n) {
                self.check_map_args(method, args, (&kty, &vty), f, active_tier, env, in_contract);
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
                return self.container_method_ty(n, method, &f.name, *span);
            }
            if parse_channel_elem_ty(n).is_some() || n == "Tensor" || n == "StrBuf" {
                if n != "StrBuf" {
                    if let Some(g) = &mut self.purity {
                        g.effect(n, *span);
                    }
                }
                if n == "Tensor" && mutates_tensor(method) && !root_mut {
                    self.contract_effect(&format!("changes '{recv_label}'"), f, *span);
                } else if parse_channel_elem_ty(n).is_some() && method != "len" {
                    self.contract_effect("uses a channel", f, *span);
                }
                if n == "Tensor" && method == "save_gguf" {
                    self.require_effect("Fs", f, *span);
                }
                if writes && !root_mut {
                    self.error(
                        "IMMUTABLE_MUTATION",
                        &f.name,
                        *span,
                        format!(
                            "cannot call mutating method '.{}' on StrBuf inside immutable '{}'",
                            method, recv_label
                        ),
                        vec![format!("declare `mut {}`", recv_label)],
                    );
                }
                if let (Some(elem_ty), "send", [a]) =
                    (parse_channel_elem_ty(n), method.as_str(), args)
                {
                    let channel = expr_path(receiver);
                    self.check_sent(a, &elem_ty, &channel, f, active_tier, env, in_contract);
                } else {
                    for a in args {
                        self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                    }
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
                        self.check_mut_receiver(root_var.as_deref(), &mf, args, f, env, *span);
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
                    if self_param.mode == ParamMode::Take
                        && matches!(
                            Self::peel_transparent_expr(receiver),
                            Expr::FieldAccess { .. }
                        )
                    {
                        self.error(
                                    "DROP_ALIAS",
                                    &f.name,
                                    *span,
                                    format!(
                                        "cannot move owned field out of enclosing struct via `take self` method '{}.{}'",
                                        tname, method
                                    ),
                                    vec![],
                                );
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
        let not_owned = env.get(&vn).filter(|info| !info.owned);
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
}

/// How the program names a variable or a field.
fn expr_path(e: &Expr) -> String {
    match e.transparent() {
        Expr::Var(name, _) => name.clone(),
        Expr::FieldAccess { expr, field, .. } => format!("{}.{field}", expr_path(expr)),
        _ => "<expr>".into(),
    }
}
