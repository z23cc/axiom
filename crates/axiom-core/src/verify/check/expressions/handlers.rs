//! `handle body with Effect { .. }`. The arms run while the body runs, each as often as the body
//! uses its operation.
use super::super::*;

impl Checker<'_> {
    pub(super) fn check_handle(
        &mut self,
        (body, effect, arms, span): (&Expr, &str, &[HandlerArm], Span),
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        expected: Option<&TypeExpr>,
        in_contract: bool,
    ) -> TypeExpr {
        self.check_handled_ops(effect, arms, span, f);
        let used = self.variables_in(body, &[], env);
        let handler = self.add_handler(effect, f);
        let is_expired = |checker: &Self, var: usize| checker.moves.loans.is_expired(var);
        let gone: BTreeSet<usize> = (env.values().map(|info| info.binding_id))
            .filter(|var| is_expired(self, *var))
            .collect();
        let mut checked_arms = Vec::new();
        for arm in arms {
            let reported = self.diagnostics.len();
            let ops = self.effects.get(effect).map(|def| &def.ops);
            let op = ops.and_then(|ops| ops.iter().find(|op| op.name == arm.op_name).cloned());
            if let Some(op) = op {
                if arm.params.len() != op.params.len() {
                    self.error(
                        "ARG_COUNT_MISMATCH",
                        &f.name,
                        arm.span,
                        format!(
                            "handler arm '{effect}.{}' expects {} parameters, got {}",
                            arm.op_name,
                            op.params.len(),
                            arm.params.len()
                        ),
                        vec![],
                    );
                    continue;
                }
                let checked = (effect, arm, &op);
                let facts =
                    self.check_handler_arm(checked, &used, f, active_tier, env, in_contract);
                self.add_arm(handler, &arm.op_name, &facts, arm.span);
                checked_arms.push((arm, facts, self.diagnostics.len() == reported));
            }
        }
        let changes = self.changes.len();
        let moved = self.moves.moved.clone();
        self.handled_effects.push(Handled {
            effect: effect.to_string(),
            changes: self.changes_of_arms(checked_arms.iter().map(|(_, facts, _)| facts)),
        });
        let ty = self.check_handled(handler, |checker| {
            checker.check_expr(body, f, active_tier, env, expected, in_contract)
        });
        self.handled_effects.pop();
        for (arm, facts, _) in &checked_arms {
            let name = format!("the handler of {effect}.{}", arm.op_name);
            self.run_closure(&name, facts, f, arm.span);
        }
        // Each arm can run again after the body or an arm changed something.
        for (arm, ..) in checked_arms.iter().filter(|(_, _, is_right)| *is_right) {
            let used = self.variables_in(&arm.body, &arm.params, env);
            let mut used = used.into_iter();
            let expired = used.find(|(var, _)| is_expired(self, *var) && !gone.contains(var));
            if let Some((var, name)) = expired {
                self.refuse_expired_element(&name, var, f, arm.span);
            }
        }
        for arm in arms {
            let is_moved = |var: &usize| {
                self.changes[changes..].contains(&(*var, true))
                    || (self.moves.moved.contains_key(var) && !moved.contains_key(var))
            };
            let used = self.variables_in(&arm.body, &arm.params, env);
            let moved = used.into_iter().find(|(var, _)| is_moved(var));
            if let Some((_, name)) = moved {
                self.error(
                    "MVS_ALIASING_VIOLATION",
                    &f.name,
                    arm.span,
                    format!(
                        "handler arm '{}' uses '{name}', but the handled expression moves it \
                         while the arm can run",
                        arm.op_name
                    ),
                    vec![format!("move '{name}' after the `handle`")],
                );
            }
        }
        ty
    }

    /// The variables that `code` with these parameters takes from `env`, with the name of each.
    fn variables_in(
        &self,
        code: &Expr,
        params: &[String],
        env: &BTreeMap<String, VarInfo>,
    ) -> BTreeMap<usize, String> {
        let mut names = BTreeSet::new();
        collect_free_vars_expr(code, &params.iter().cloned().collect(), &mut names);
        let names = names
            .iter()
            .map(|name| name.strip_prefix("fn:").unwrap_or(name));
        names
            .filter_map(|name| Some((env.get(name)?.binding_id, name.to_string())))
            .collect()
    }

    /// Checks that there is an arm for each operation of the effect, and no other arm.
    fn check_handled_ops(&mut self, effect: &str, arms: &[HandlerArm], span: Span, f: &FnDef) {
        let Some(def) = self.effects.get(effect) else {
            self.error(
                "UNKNOWN_EFFECT",
                &f.name,
                span,
                format!("cannot handle unknown effect '{effect}'"),
                vec![],
            );
            return;
        };
        let has_arm = |op: &EffectOpDef| arms.iter().any(|arm| arm.op_name == op.name);
        let missing = def.ops.iter().filter(|op| !has_arm(op));
        let missing: Vec<_> = missing.map(|op| op.name.clone()).collect();
        let is_op = |arm: &HandlerArm| def.ops.iter().any(|op| op.name == arm.op_name);
        let unknown: Vec<_> = arms.iter().filter(|arm| !is_op(arm)).collect();
        if !missing.is_empty() {
            self.error(
                "EFFECT_HANDLER_NON_EXHAUSTIVE",
                &f.name,
                span,
                format!(
                    "handler for effect '{effect}' is missing operations: [{}]",
                    missing.join(", ")
                ),
                vec!["handle every operation declared in the effect".into()],
            );
        }
        for arm in unknown {
            self.error(
                "UNKNOWN_EFFECT_OP",
                &f.name,
                arm.span,
                format!(
                    "handler arm '{}' is not an operation of effect '{effect}'",
                    arm.op_name
                ),
                vec![],
            );
        }
    }

    fn check_handler_arm(
        &mut self,
        (effect, arm, op): (&str, &HandlerArm, &EffectOpDef),
        used: &BTreeMap<usize, String>,
        f: &FnDef,
        active_tier: Tier,
        env: &BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> ClosureFacts {
        let name = format!("{effect}.{}", arm.op_name);
        let moves = self.moves.clone();
        // The code that runs the operation gets the value.
        self.keep(&arm.body);
        let (ty, facts) = self.in_closure(|checker| {
            let mut env = checker.captured_env(env);
            for (param, declared) in arm.params.iter().zip(&op.params) {
                let owned = declared.mode == ParamMode::Take
                    || !checker.is_owned_heap_handle_ty(&declared.ty);
                let info = checker.new_var(declared.ty.clone(), false, false, owned);
                if declared.mode == ParamMode::Read {
                    checker.lent.insert(info.binding_id);
                }
                checker.bind(&mut env, param, info, f, arm.span);
            }
            let ret = Some(&op.ret_ty);
            let ty = checker.in_value_body(("a handler", ret), &arm.body, f, |checker| {
                let body = &arm.body;
                let ty = checker.check_expr(body, f, active_tier, &mut env, ret, in_contract);
                (Self::is_guessed_ty(body, &ty, &env), ty)
            });
            checker.check_gives(&arm.body, &ty, Goes::Out("from this handler"), f, &env);
            ty
        });
        self.moves = moves;
        if !self.type_assignable(&ty, &op.ret_ty) {
            self.error(
                "TYPE_MISMATCH",
                &f.name,
                arm.span,
                format!(
                    "handler arm '{name}' must return {}, found {}",
                    op.ret_ty.display(),
                    ty.display()
                ),
                vec![],
            );
        }
        // An arm has its own copy of a number, but no copy of a container.
        let shares = |var: usize, name: &str| {
            let info = env.get(name).filter(|info| info.binding_id == var);
            info.is_none_or(|info| self.is_owned_heap_handle_ty(&info.ty))
        };
        let is_used = |var: usize| {
            used.contains_key(&var)
                || (self.moves.shared.others(var)).any(|other| used.contains_key(&other))
        };
        let mut changes = facts.changes.iter();
        if let Some((_, changed)) =
            changes.find(|(var, name)| shares(**var, name) && is_used(**var))
        {
            self.error(
                "MVS_ALIASING_VIOLATION",
                &f.name,
                arm.span,
                format!("handler arm '{name}' changes '{changed}', which the handled expression uses"),
                vec![format!(
                    "give the handled expression a copy of '{changed}', or change it after the `handle`"
                )],
            );
        }
        facts
    }
}
