use super::super::*;
use crate::opt::generic_types::unlabelled;
use crate::verify::expr_ty::{builtin_method_ty, table_method_ty};

impl Checker {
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
        // Built-in system effects & table operations!
        let builtin_ty = builtin_method_ty(receiver, method).unwrap_or(TypeExpr::Unit);
        match receiver.as_str() {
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
            "Map" => {
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                if matches!(method.as_str(), "new_str" | "with_capacity_str") {
                    TypeExpr::Named("Map<str,u64>".into())
                } else if let Some(TypeExpr::Named(n)) = expected {
                    if n.starts_with("Map<") || n == "StrMap" {
                        TypeExpr::Named(n.clone())
                    } else {
                        TypeExpr::Named("Map".into())
                    }
                } else {
                    TypeExpr::Named("Map".into())
                }
            }
            "StrMap" => {
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                TypeExpr::Named("Map<str,u64>".into())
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
                    if vinfo.ty == TypeExpr::Named("Vec".into()) {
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
                        if matches!(method.as_str(), "push" | "set" | "pop" | "reserve")
                            && !vinfo.mutable
                        {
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
                    if vinfo.ty == TypeExpr::Named("Map".into()) {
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
                        if matches!(method.as_str(), "set" | "remove" | "reserve") && !vinfo.mutable
                        {
                            self.error(
                                "IMMUTABLE_MUTATION",
                                &f.name,
                                *span,
                                format!(
                                    "cannot call mutating method '{}.{}' on immutable Map",
                                    other, method
                                ),
                                vec![format!("declare `let mut {} = Map.new();`", other)],
                            );
                        }
                        return self.container_method_ty("Map", method, &f.name, *span);
                    }
                    if vinfo.ty == TypeExpr::Named("Vec<f64>".into()) {
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        if matches!(method.as_str(), "push" | "set" | "reserve") && !vinfo.mutable {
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
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        if matches!(method.as_str(), "push" | "set" | "reserve") && !vinfo.mutable {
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
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        if matches!(
                            method.as_str(),
                            "push" | "set" | "set_unchecked" | "pop" | "reserve"
                        ) && !vinfo.mutable
                        {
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
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        if matches!(
                            method.as_str(),
                            "push" | "set" | "set_unchecked" | "pop" | "reserve"
                        ) && !vinfo.mutable
                        {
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
                            for a in args {
                                self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                            }
                            if matches!(
                                method.as_str(),
                                "push" | "set" | "set_unchecked" | "reserve"
                            ) && !vinfo.mutable
                            {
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
                            if method == "set" {
                                if let Some(ka) = args.first() {
                                    let kt = self.check_expr(
                                        &ka.expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&kty),
                                        in_contract,
                                    );
                                    let key = unlabelled(self.resolve_alias(&kty));
                                    if matches!(key, TypeExpr::Union(_)) {
                                        self.error(
                                            "TYPE_MISMATCH",
                                            &f.name,
                                            ka.span,
                                            format!(
                                                "the keys of a Map cannot have the union type {}",
                                                kty.display()
                                            ),
                                            vec![],
                                        );
                                    } else if !self.type_assignable(&kt, &kty) {
                                        self.error(
                                            "TYPE_MISMATCH",
                                            &f.name,
                                            ka.span,
                                            format!(
                                                "Map key type mismatch: expected {}, found {}",
                                                kty.display(),
                                                kt.display()
                                            ),
                                            vec![],
                                        );
                                    }
                                }
                                if let Some(va) = args.get(1) {
                                    let vt = self.check_expr(
                                        &va.expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&vty),
                                        in_contract,
                                    );
                                    if !self.type_assignable(&vt, &vty) {
                                        self.error(
                                            "TYPE_MISMATCH",
                                            &f.name,
                                            va.span,
                                            format!(
                                                "Map value type mismatch: expected {}, found {}",
                                                vty.display(),
                                                vt.display()
                                            ),
                                            vec![],
                                        );
                                    }
                                }
                            } else if method == "reserve" {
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
                            } else {
                                for a in args {
                                    self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&kty),
                                        in_contract,
                                    );
                                }
                            }
                            if matches!(method.as_str(), "set" | "remove" | "reserve")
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
                            if method == "send" {
                                if let Some(a) = args.first() {
                                    let aty = self.check_expr(
                                        &a.expr,
                                        f,
                                        active_tier,
                                        env,
                                        Some(&elem_ty),
                                        in_contract,
                                    );
                                    if !self.type_assignable(&aty, &elem_ty) {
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
                                    if self.is_non_channel_owned_handle_ty(&elem_ty) {
                                        if !matches!(
                                            Self::peel_transparent_expr(&a.expr),
                                            Expr::Var(_, _)
                                        ) && self.expr_may_borrow_handle(&a.expr, env)
                                        {
                                            self.error(
                                                        "MVS_MOVE_FROM_BORROW",
                                                        &f.name,
                                                        a.span,
                                                        format!(
                                                            "cannot transfer ownership of borrowed container element into '{}'",
                                                            other
                                                        ),
                                                        vec![],
                                                    );
                                        } else if a.mode != ParamMode::Take {
                                            if let Some(vn) = expr_root_var(&a.expr) {
                                                self.error(
                                                            "CONCURRENT_SEND_REQUIRES_TAKE",
                                                            &f.name,
                                                            a.span,
                                                            format!(
                                                                "sending owned heap handle '{}' ({}) over '{}' requires explicit ownership transfer `take {}` (prevents cross-thread data race & double-free!)",
                                                                vn,
                                                                elem_ty.display(),
                                                                other,
                                                                vn
                                                            ),
                                                            vec![format!("{}.send(take {})", other, vn)],
                                                        );
                                            }
                                        } else if let Some(vn) = expr_root_var(&a.expr) {
                                            let not_owned = env
                                                .get(&vn)
                                                .filter(|si| !si.owned)
                                                .map(|si| si.ty.display());
                                            if let Some(ty_disp) = not_owned {
                                                self.error(
                                                            "MVS_MOVE_FROM_BORROW",
                                                            &f.name,
                                                            a.span,
                                                            format!(
                                                                "cannot transfer ownership via `take {}` into '{}' because '{}' is borrowed",
                                                                vn, other, vn
                                                            ),
                                                            vec![format!(
                                                                "accept parameter as `take {}: {}`",
                                                                vn, ty_disp
                                                            )],
                                                        );
                                            } else {
                                                self.mark_var_moved(env, &vn, a.span.line);
                                            }
                                        }
                                    } else if a.mode == ParamMode::Take {
                                        if let Some(vn) = expr_root_var(&a.expr) {
                                            self.mark_var_moved(env, &vn, a.span.line);
                                        }
                                    }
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
                        if method == "save_gguf" {
                            self.require_effect("Fs", f, *span);
                        }
                        for a in args {
                            self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                        }
                        return self.container_method_ty("Tensor", method, &f.name, *span);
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
                                if let Some(gfn) = self.fns.get(gpu_fn_name).cloned() {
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
                    if other == "Map<u64,u64>" {
                        TypeExpr::Named("Map".into())
                    } else {
                        TypeExpr::Named(other.to_string())
                    }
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
        let method = &method.to_string();
        let span = &span;
        let rty = self.check_expr(receiver, f, active_tier, env, None, in_contract);
        let resolved_rty = self.resolve_alias(&rty).clone();
        let root_var = expr_root_var(receiver);
        let root_mut = root_var
            .as_deref()
            .and_then(|rv| env.get(rv))
            .map(|vi| vi.mutable)
            .unwrap_or(true);
        let recv_label = root_var.as_deref().unwrap_or("<expr>");

        if let TypeExpr::Named(ref n) = resolved_rty {
            if n == "Vec" {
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
                if matches!(
                    method.as_str(),
                    "push" | "set" | "set_unchecked" | "pop" | "reserve"
                ) && !root_mut
                {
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
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                if matches!(
                    method.as_str(),
                    "push" | "set" | "set_unchecked" | "pop" | "reserve"
                ) && !root_mut
                {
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
            if n == "Map" || parse_map_kv_tys(n).is_some() {
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
                }
                if matches!(method.as_str(), "set" | "remove" | "reserve") && !root_mut {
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
            if parse_channel_elem_ty(n).is_some() || n == "Tensor" {
                if n == "Tensor" && method == "save_gguf" {
                    self.require_effect("Fs", f, *span);
                }
                for a in args {
                    self.check_expr(&a.expr, f, active_tier, env, None, in_contract);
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
}
