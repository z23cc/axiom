//! The operations of a table: which columns they take, and which values get into a column.
use super::super::*;
use super::methods::DECLASSIFY;
use crate::opt::generic_types::unlabelled;

impl<'m> Checker<'m> {
    /// Checks the call of `method` on the table `def`, and tells what it returns.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_table_call(
        &mut self,
        def: &TableDef,
        method: &str,
        args: &[CallArg],
        span: Span,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) -> TypeExpr {
        let table = &def.name;
        let Some(op) = builtins::lookup(builtins::TABLE, method, false) else {
            let message = format!("{table} has no method '{method}'");
            let advice = builtins::suggest(builtins::TABLE, method, false);
            self.error("UNKNOWN_METHOD", &f.name, span, message, advice);
            return TypeExpr::Unit;
        };
        self.check_op(op, args.len(), def.fields.len(), f, span);
        self.check_effect_and_tier_for_table(table, f, active_tier, span);
        self.check_contract_table_call(table, method, f, span);
        self.note_table_op(table, op, args, span);
        self.check_column_write(def, method, args, f, span);
        // The `@gpu fn` that a call gives, which gets the argument after it.
        let mut kernel = None;
        let mut operands = Vec::new();
        for (nth, arg) in args.iter().enumerate() {
            let param = op.params.get(nth);
            if matches!(param, Some(&("Column" | "GpuFn"))) {
                let Expr::Var(name, _) = &arg.expr else {
                    let what = match param {
                        Some(&"Column") => "the name of a column",
                        _ => "the name of a `@gpu fn`",
                    };
                    let message = format!("`{method}` of a table takes {what} here");
                    self.error("TYPE_MISMATCH", &f.name, arg.span, message, vec![]);
                    continue;
                };
                if param == Some(&"GpuFn") {
                    kernel = self.check_kernel(name, args.len() - 1, f, arg.span);
                    continue;
                }
                self.lookup_table_field(table, name, &f.name, arg.span);
                if let Some(column) = def.fields.iter().find(|column| column.name == *name) {
                    self.check_bulk_column(op, (table, column), f, arg.span);
                }
                continue;
            }
            let place = match (method, kernel) {
                ("insert", _) => (def.fields.get(nth))
                    .map(|column| (format!("column '{table}.{}'", column.name), &column.ty)),
                (_, Some(kernel)) => (kernel.params.last())
                    .map(|param| (format!("'{}' of '{}'", param.name, kernel.name), &param.ty)),
                _ => None,
            };
            let expected = place.as_ref().map(|(_, ty)| (*ty).clone());
            let expected = expected.or_else(|| op.param_ty(nth));
            let expected = expected.as_ref();
            let found = self.check_expr(&arg.expr, f, active_tier, env, expected, in_contract);
            self.keep_value(&arg.expr, &found, f, env, in_contract);
            operands.push(self.operand(&arg.expr, &found, arg.mode, env));
            if found.is_tainted() {
                self.error(
                    "INFO_FLOW_TAINTED_SINK",
                    &f.name,
                    arg.span,
                    format!(
                        "cannot pass Tainted value ({}) into table '{table}.{method}'",
                        found.display()
                    ),
                    vec!["sanitize untrusted input first".into()],
                );
            } else if let Some((place, ty)) = place {
                self.check_given(&place, &arg.expr, (&found, ty), f, env);
            } else {
                self.check_op_arg(op, nth, &arg.expr, &found, f, env);
            }
        }
        self.check_operands_stay(&operands, f);
        let ret = op.result(table);
        match self.in_contract {
            true => ret,
            false => self.types.table_result(ret, table, method, args),
        }
    }

    /// Checks `key` in `table[key]`: a key of this table, or the number of a row.
    pub(in crate::verify::check) fn check_row_key(
        &mut self,
        table: &str,
        key: &Expr,
        f: &FnDef,
        active_tier: Tier,
        env: &mut BTreeMap<String, VarInfo>,
        in_contract: bool,
    ) {
        let expected = TypeExpr::Key(table.into());
        let found = self.check_expr(key, f, active_tier, env, Some(&expected), in_contract);
        let is_key = match self.resolve_alias(&found) {
            TypeExpr::U64 => true,
            // The copies of a generic function are checked with the types it gets.
            TypeExpr::Named(name) => self.active_type_params.contains(name),
            ty => ty == &expected,
        };
        if !is_key {
            let (expected, found) = (expected.display(), found.display());
            let message = format!("expected {expected}, found {found}");
            self.error("KEY_TYPE_MISMATCH", &f.name, key.span(), message, vec![]);
        }
    }

    /// Checks that `value`, which has the type `found`, can get into a `place` of type `expected`.
    fn check_given(
        &mut self,
        place: &str,
        value: &Expr,
        (found, expected): (&TypeExpr, &TypeExpr),
        f: &FnDef,
        env: &BTreeMap<String, VarInfo>,
    ) {
        // The number of a row is a key, too. The first row of a table that points to its own rows has
        // no other one.
        let is_row = matches!(self.resolve_alias(expected), TypeExpr::Key(_))
            && matches!(self.resolve_alias(found), TypeExpr::U64);
        if is_row || self.type_assignable(found, expected) || Self::is_guessed_ty(value, found, env)
        {
            return;
        }
        let advice = match self.resolve_alias(found) {
            TypeExpr::Secret(..) => vec![DECLASSIFY.into()],
            _ => (self.take_out_advice(found, Some(expected)).into_iter()).collect(),
        };
        let (expects, found) = (expected.display(), found.display());
        let message = format!("{place} expects {expects}, found {found}");
        self.error("TYPE_MISMATCH", &f.name, value.span(), message, advice);
    }

    /// Checks that `op`, which computes the values of a whole column, can take `column`.
    fn check_bulk_column(
        &mut self,
        op: &builtins::Op,
        (table, column): (&str, &FieldDef),
        f: &FnDef,
        span: Span,
    ) {
        use TypeExpr::{Bool, F64, I64, U64};
        let takes: &[TypeExpr] = match op.name {
            "gpu_apply" | "gpu_apply2" => &[U64, I64, F64, Bool],
            _ => &[U64, I64],
        };
        if takes.contains(self.resolve_alias(&column.ty)) {
            return;
        }
        let types: Vec<_> = takes.iter().map(TypeExpr::display).collect();
        self.error(
            "TYPE_MISMATCH",
            &f.name,
            span,
            format!(
                "`{}` cannot take column '{table}.{}' of type {}",
                op.name,
                column.name,
                column.ty.display()
            ),
            vec![format!(
                "it takes a column of type {}; use a `for` loop over the rows",
                types.join(", ")
            )],
        );
    }

    /// Refuses an operation that writes a number to each row of a column without a check, if the
    /// type of the column has a condition or is not a single value.
    fn check_column_write(
        &mut self,
        table: &TableDef,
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
        let mut written =
            (table.fields.iter()).filter(|field| column.is_none_or(|column| *column == field.name));
        let Some(field) = written.find(|field| !self.takes_any_number(&field.ty)) else {
            return;
        };
        let (table, name, ty) = (&table.name, &field.name, field.ty.display());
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

    /// Checks that a table can run the function `name` on `count` values of each row.
    fn check_kernel(
        &mut self,
        name: &str,
        count: usize,
        f: &FnDef,
        span: Span,
    ) -> Option<&'m FnDef> {
        let Some(kernel) = self.fns.get(name).copied() else {
            let message = format!("undefined @gpu function '{name}'");
            self.error("UNKNOWN_FUNCTION", &f.name, span, message, vec![]);
            return None;
        };
        if kernel.tier != Tier::Gpu {
            self.error(
                "GPU_FN_REQUIRED",
                &f.name,
                span,
                format!(
                    "gpu_apply requires a `@gpu fn`, but '{name}' is {}",
                    kernel.tier.as_str()
                ),
                vec![format!("annotate `{name}` with `@gpu`")],
            );
        }
        if !kernel.uses.is_empty() {
            self.error(
                "GPU_FN_IMPURE",
                &f.name,
                span,
                format!("@gpu fn '{name}' must be pure (cannot declare `uses {{ ... }}`)"),
                vec!["remove side effects from @gpu kernel function".into()],
            );
        }
        if kernel.params.len() != count {
            self.error(
                "ARG_COUNT_MISMATCH",
                &f.name,
                span,
                format!(
                    "'{name}' takes {} arguments, but this call gives it {count}: each column, \
                     and the argument after '{name}'",
                    kernel.params.len()
                ),
                vec![],
            );
        }
        Some(kernel)
    }
}
