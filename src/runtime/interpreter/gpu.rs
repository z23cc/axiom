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

impl Interpreter<'_> {
    /// `v` as a parameter or a column of type `ty`. An integer and an `f64` are converted by value,
    /// and everything else keeps its bits.
    fn converted(&self, v: Value, ty: &TypeExpr) -> Value {
        let ty = self.types.resolve(ty);
        match (&v, ty) {
            (Value::U64(n), TypeExpr::F64) => return Value::F64(*n as f64),
            (Value::I64(n), TypeExpr::F64) => return Value::F64(*n as f64),
            (Value::F64(x), TypeExpr::U64) => return Value::U64(*x as u64),
            (Value::F64(x), TypeExpr::I64) => return Value::I64(*x as i64),
            _ => {}
        }
        match (slot(&v), ty) {
            (Some(bits), TypeExpr::U64) => Value::U64(bits),
            (Some(bits), TypeExpr::I64) => Value::I64(bits as i64),
            (Some(bits), TypeExpr::Bool) => Value::Bool(bits & 1 == 1),
            (Some(bits), TypeExpr::F64) => Value::F64(f64::from_bits(bits)),
            _ => v,
        }
    }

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
        let Some(params) = self.fns.get(kernel).map(|f| f.params.clone()) else {
            let unknown = format!("unknown @gpu fn '{kernel}'");
            return Err(RuntimeFault::RuntimeError(unknown));
        };
        let table_def = self.tables_def[table].clone();
        let column = table_def.fields.iter().find(|field| field.name == names[0]);
        let rows = self.world.tables.get(table).map_or(0, Vec::len);
        for row in 0..rows {
            let cells = &self.world.tables[table][row];
            let cells = names.iter().filter_map(|name| cells.get(*name)).cloned();
            let mut values: Vec<_> = cells
                .chain(extra.clone())
                .zip(&params)
                .map(|(v, p)| self.converted(v, &p.ty))
                .collect();
            let mut value = self.call_fn(kernel, &mut values)?;
            if let Some(column) = column {
                value = self.converted(value, &column.ty);
            }
            if let Some(rows) = self.world.tables.get_mut(table) {
                rows[row].insert(names[0].to_string(), value);
            }
        }
        Ok(())
    }
}
