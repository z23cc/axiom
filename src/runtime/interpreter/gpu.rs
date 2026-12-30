//! `Table.gpu_apply` and `Table.gpu_apply2`.

use super::*;

/// The 64 bits that a column of a native table holds for a scalar.
fn slot(v: &Value) -> Option<u64> {
    match v {
        Value::U64(n) => Some(*n),
        Value::I64(n) => Some(*n as u64),
        Value::Bool(b) => Some(u64::from(*b)),
        Value::F64(x) => Some(x.to_bits()),
        _ => None,
    }
}

fn integer_to_f64(v: &Value, ty: &TypeExpr) -> Option<Value> {
    match (v, ty) {
        (Value::U64(n), TypeExpr::F64) => Some(Value::F64(*n as f64)),
        (Value::I64(n), TypeExpr::F64) => Some(Value::F64(*n as f64)),
        _ => None,
    }
}

fn f64_to_integer(v: &Value, ty: &TypeExpr) -> Option<Value> {
    match (v, ty) {
        (Value::F64(x), TypeExpr::U64) => Some(Value::U64(*x as u64)),
        (Value::F64(x), TypeExpr::I64) => Some(Value::I64(*x as i64)),
        _ => None,
    }
}

/// What a place of type `ty` reads in the slot of `v`.
fn same_bits(v: Value, ty: &TypeExpr) -> Value {
    match (slot(&v), ty) {
        (Some(bits), TypeExpr::U64) => Value::U64(bits),
        (Some(bits), TypeExpr::I64) => Value::I64(bits as i64),
        (Some(bits), TypeExpr::Bool) => Value::Bool(bits & 1 == 1),
        (Some(bits), TypeExpr::F64) => Value::F64(f64::from_bits(bits)),
        _ => v,
    }
}

impl Interpreter<'_> {
    /// Stores what a kernel makes of the first `count` arguments, which name columns, in the first
    /// of them. The kernel is the next argument, and a value for all rows can follow.
    pub(super) fn gpu_apply(
        &mut self,
        table: &str,
        args: &[CallArg],
        count: usize,
        env: &mut BTreeMap<String, Value>,
    ) -> Result<(), RuntimeFault> {
        let mut names = Vec::new();
        for arg in args.iter().take(count + 1) {
            let Expr::Var(name, _) = &arg.expr else {
                let expected = "a GPU map expects the names of columns and of a @gpu fn";
                return Err(RuntimeFault::RuntimeError(expected.into()));
            };
            names.push(name.as_str());
        }
        let kernel = names.pop().unwrap_or_default();
        let extra = match args.get(count + 1) {
            Some(arg) => Some(self.eval_expr(&arg.expr, env)?),
            None => None,
        };
        let Some(kernel_fn) = self.fns.get(kernel) else {
            let unknown = format!("unknown @gpu fn '{kernel}'");
            return Err(RuntimeFault::RuntimeError(unknown));
        };
        let params = kernel_fn.params.iter();
        let params: Vec<_> = params.map(|p| self.types.resolve(&p.ty).clone()).collect();
        let extra = extra.zip(params.get(count)).map(|(v, ty)| {
            let by_value = integer_to_f64(&v, ty).or_else(|| f64_to_integer(&v, ty));
            by_value.unwrap_or_else(|| same_bits(v, ty))
        });
        let fields = &self.tables_def[table].fields;
        let column = fields.iter().find(|field| field.name == names[0]);
        let column = column.map(|field| self.types.resolve(&field.ty).clone());
        let rows = self.world.tables.get(table).map_or(0, Vec::len);
        for row in 0..rows {
            let cells = &self.world.tables[table][row];
            let cells = names.iter().zip(&params).map(|(name, ty)| {
                let cell = cells.get(*name).cloned().unwrap_or(Value::U64(0));
                integer_to_f64(&cell, ty).unwrap_or_else(|| same_bits(cell, ty))
            });
            let mut values: Vec<_> = cells.chain(extra.clone()).collect();
            let mut value = self.call_fn(kernel, &mut values)?;
            if let Some(ty) = &column {
                value = f64_to_integer(&value, ty).unwrap_or_else(|| same_bits(value, ty));
            }
            if let Some(rows) = self.world.tables.get_mut(table) {
                rows[row].insert(names[0].to_string(), value);
            }
        }
        Ok(())
    }
}
