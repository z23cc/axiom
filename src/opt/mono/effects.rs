use super::*;

// ============================================================================

struct EffectSpecializer {
    effects: BTreeMap<String, EffectDef>,
    orig_fns: BTreeMap<String, FnDef>,
    generated_fns: Vec<FnDef>,
    counter: usize,
    inlined_ops: usize,
}

pub(super) fn specialize_effects(m: &mut Module, stats: &mut MonoStats) {
    if !m.items.iter().any(|item| matches!(item, Item::Effect(_))) {
        return;
    }
    let mut effects = BTreeMap::new();
    let mut orig_fns = BTreeMap::new();
    for item in &m.items {
        match item {
            Item::Effect(e) => {
                effects.insert(e.name.clone(), e.clone());
            }
            Item::Fn(f) => {
                orig_fns.insert(f.name.clone(), f.clone());
            }
            _ => {}
        }
    }

    let mut sp = EffectSpecializer {
        effects,
        orig_fns,
        generated_fns: Vec::new(),
        counter: 0,
        inlined_ops: 0,
    };

    let empty_handlers: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for item in &mut m.items {
        match item {
            Item::Fn(f) => sp.rewrite_block(&mut f.body, &empty_handlers),
            Item::Test(t) => sp.rewrite_block(&mut t.body, &empty_handlers),
            _ => {}
        }
    }

    let effect_names: BTreeSet<String> = sp.effects.keys().cloned().collect();
    // Drop unspecialized effectful templates (all call sites are now zero-cost direct clones!)
    m.items
        .retain(|it| !matches!(it, Item::Fn(f) if f.uses.iter().any(|u| effect_names.contains(u))));
    for gf in sp.generated_fns {
        m.items.push(Item::Fn(gf));
    }
    stats.effect_handlers_inlined = sp.inlined_ops;
}

impl EffectSpecializer {
    fn next_id(&mut self) -> usize {
        self.counter += 1;
        self.counter
    }

    fn rewrite_block(
        &mut self,
        blk: &mut Block,
        active: &BTreeMap<String, BTreeMap<String, String>>,
    ) {
        for stmt in &mut blk.stmts {
            self.rewrite_stmt(stmt, active);
        }
        if let Some(tail) = &mut blk.tail {
            self.rewrite_expr(tail, active);
        }
    }

    fn rewrite_stmt(
        &mut self,
        stmt: &mut Stmt,
        active: &BTreeMap<String, BTreeMap<String, String>>,
    ) {
        match stmt {
            Stmt::Let { value, .. } => self.rewrite_expr(value, active),
            Stmt::Assign { target, value, .. } => {
                if let LValue::TableField { key, .. } = target {
                    self.rewrite_expr(key, active);
                }
                self.rewrite_expr(value, active);
            }
            Stmt::Return { value: Some(v), .. } => self.rewrite_expr(v, active),
            Stmt::Fail {
                message: Some(m), ..
            } => self.rewrite_expr(m, active),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.rewrite_expr(cond, active);
                self.rewrite_block(then_blk, active);
                if let Some(eb) = else_blk {
                    self.rewrite_block(eb, active);
                }
            }
            Stmt::While { cond, body, .. } => {
                self.rewrite_expr(cond, active);
                self.rewrite_block(body, active);
            }
            Stmt::ForRange {
                start, end, body, ..
            } => {
                self.rewrite_expr(start, active);
                self.rewrite_expr(end, active);
                self.rewrite_block(body, active);
            }
            Stmt::ExprStmt { expr, .. } => self.rewrite_expr(expr, active),
            _ => {}
        }
    }

    fn rewrite_expr(
        &mut self,
        expr: &mut Expr,
        active: &BTreeMap<String, BTreeMap<String, String>>,
    ) {
        // Handle `handle <body> with <Eff> { op(p) => arm_body, ... }`!
        if let Expr::Handle {
            body,
            effect,
            arms,
            span,
        } = expr
        {
            let eff_name = effect.clone();
            let span_copy = *span;
            let mut op_fn_map: BTreeMap<String, String> = BTreeMap::new();

            // Lower each handler arm into a zero-overhead specialized helper function!
            if let Some(eff_def) = self.effects.get(&eff_name).cloned() {
                for arm in arms.iter() {
                    if let Some(op_def) = eff_def.ops.iter().find(|o| o.name == arm.op_name) {
                        let hid = self.next_id();
                        let helper_name = format!("__eff_{}_{}_{}", eff_name, arm.op_name, hid);
                        let mut arm_body = arm.body.clone();
                        self.rewrite_expr(&mut arm_body, active);
                        let params: Vec<Param> = arm
                            .params
                            .iter()
                            .zip(op_def.params.iter())
                            .map(|(pname, op_p)| Param {
                                mode: ParamMode::Read,
                                name: pname.clone(),
                                ty: op_p.ty.clone(),
                                span: arm.span,
                            })
                            .collect();
                        let helper = FnDef {
                            tier: Tier::Shared,
                            reactive: false,
                            memo: false,
                            fast_math: false,
                            is_priv: false,
                            origin_module: None,
                            name: helper_name.clone(),
                            type_params: Vec::new(),
                            type_bounds: Vec::new(),
                            params,
                            ret_ty: op_def.ret_ty.clone(),
                            uses: Vec::new(),
                            fails: Vec::new(),
                            requires: Vec::new(),
                            ensures_bind: None,
                            ensures: Vec::new(),
                            decreases: None,
                            body: Block {
                                stmts: Vec::new(),
                                tail: Some(Box::new(arm_body)),
                                span: arm.span,
                            },
                            span: span_copy,
                        };
                        self.generated_fns.push(helper);
                        op_fn_map.insert(arm.op_name.clone(), helper_name);
                    }
                }
            }

            let mut next_active = active.clone();
            next_active.insert(eff_name, op_fn_map);
            let mut specialized_body = (**body).clone();
            self.rewrite_expr(&mut specialized_body, &next_active);
            *expr = specialized_body;
            return;
        }

        // Direct effect op call `Eff.op(args...)` -> static direct call to `__eff_Eff_op_N(args...)`!
        if let Expr::MethodCall {
            receiver,
            method,
            args,
            span,
        } = expr
        {
            for a in args.iter_mut() {
                self.rewrite_expr(&mut a.expr, active);
            }
            if let Some(op_map) = active.get(receiver) {
                if let Some(helper_name) = op_map.get(method) {
                    self.inlined_ops += 1;
                    *expr = Expr::Call {
                        callee: helper_name.clone(),
                        args: args.clone(),
                        span: *span,
                    };
                }
            }
            return;
        }

        // Transitive function call `foo(args...)` where `foo` uses an active handled effect!
        if let Expr::Call { callee, args, .. } = expr {
            for a in args.iter_mut() {
                self.rewrite_expr(&mut a.expr, active);
            }
            if !active.is_empty() {
                if let Some(orig) = self.orig_fns.get(callee).cloned() {
                    let uses_handled = orig.uses.iter().any(|u| active.contains_key(u));
                    if uses_handled {
                        let hid = self.next_id();
                        let spec_name = format!("{}__eff{}", orig.name, hid);
                        let mut cloned = orig;
                        cloned.name = spec_name.clone();
                        cloned.uses.retain(|u| !active.contains_key(u));
                        self.rewrite_block(&mut cloned.body, active);
                        self.generated_fns.push(cloned);
                        *callee = spec_name;
                    }
                }
            }
            return;
        }

        // Recurse into all other expressions
        match expr {
            Expr::Unary { expr: inner, .. }
            | Expr::FieldAccess { expr: inner, .. }
            | Expr::Declassify { expr: inner, .. }
            | Expr::Sanitize { expr: inner, .. }
            | Expr::Old(inner, _) => self.rewrite_expr(inner, active),
            Expr::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(lhs, active);
                self.rewrite_expr(rhs, active);
            }
            Expr::TableIndex { key, .. } => self.rewrite_expr(key, active),
            Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
                for (_, v) in fields {
                    self.rewrite_expr(v, active);
                }
            }
            Expr::TierRpc { body, .. } => self.rewrite_block(body, active),
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.rewrite_expr(scrutinee, active);
                for arm in arms {
                    self.rewrite_expr(&mut arm.body, active);
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.rewrite_expr(cond, active);
                self.rewrite_block(then_blk, active);
                self.rewrite_block(else_blk, active);
            }
            _ => {}
        }
    }
}

// ============================================================================
// PART 3: ZERO-COST STATIC CLOSURE DEFUNCTIONALIZATION (`Vec.map/filter/fold`)
