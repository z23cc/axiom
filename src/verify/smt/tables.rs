//! The rows of a table. The key of a row is its number, and only a row that exists can be used.

use super::*;

impl SmtBuilder<'_> {
    /// Forgets the cells and the number of rows of every table.
    pub(super) fn havoc_tables(&mut self, prefix: &str, state: &mut SymState) {
        for table in self.tables.values() {
            let fields = table.fields.iter().map(|field| field.name.as_str());
            for column in fields.chain([ROWS]) {
                self.havoc_column(&table.name, column, prefix, state);
            }
        }
    }

    fn row_count(&self, table: &str, state: &mut SymState) -> Option<String> {
        let column = (table.to_string(), ROWS.to_string());
        let label = format!("old({table}.len())");
        if !state.inspect_exprs.iter().any(|(l, _)| l == &label) {
            let initial = self.initial_columns.get(&column)?.clone();
            state.inspect_exprs.push((label, initial));
        }
        state.tables.get(&column).cloned()
    }

    /// Requires that `table` has the row `at`, which the program writes as `key`.
    pub(super) fn require_row(
        &mut self,
        table: &str,
        at: &str,
        key: &str,
        state: &mut SymState,
    ) -> Option<()> {
        let rows = self.row_count(table, state)?;
        self.require(
            format!("table bounds safety: {table}[{key}]"),
            "table_row_out_of_bounds".into(),
            format!("(and (>= {at} 0) (< {at} {rows}))"),
            vec![format!("ensure {key} < {table}.len() before indexing")],
            state,
        );
        Some(())
    }

    pub(super) fn store_cell(
        &mut self,
        table: &str,
        field: &str,
        at: &str,
        value: &SymVal,
        state: &mut SymState,
    ) -> Option<()> {
        if let Some(value) = value.smt_expr() {
            let sort = column_sort(&self.column_ty(table, field)?);
            let column = state.tables.get_mut(&(table.into(), field.into()))?;
            let updated = format!("(store {column} {at} {value})");
            *column = self.symbols.short(sort, updated);
        }
        Some(())
    }

    /// `T.insert(..)` with one value for each column, or with one struct that has them.
    /// The result is the key of the new row.
    pub(super) fn insert_row(
        &mut self,
        table: &str,
        values: Vec<SymVal>,
        state: &mut SymState,
    ) -> Option<SymVal> {
        let fields = &self.tables.get(table)?.fields;
        let values = match &values[..] {
            [SymVal::Struct(_, parts)] => fields
                .iter()
                .map(|field| parts.get(&field.name).cloned())
                .collect::<Option<Vec<_>>>()?,
            _ => values,
        };
        if values.len() != fields.len() {
            return None;
        }
        let at = self.row_count(table, state)?;
        for (field, value) in fields.iter().zip(values) {
            let value = self.conform(value, &field.ty);
            let place = format!("{table}[{table}.len()].{}", field.name);
            self.refine(None, &place, &value, &field.ty, state)?;
            self.store_cell(table, &field.name, &at, &value, state)?;
        }
        let rows = self.symbols.short("Int", format!("(+ {at} 1)"));
        state.assume(i64_domain(&rows));
        state.tables.insert((table.into(), ROWS.into()), rows);
        Some(SymVal::Int(at, TypeExpr::Key(table.into())))
    }

    pub(super) fn table_len(&self, table: &str, state: &mut SymState) -> Option<SymVal> {
        Some(SymVal::Int(self.row_count(table, state)?, TypeExpr::U64))
    }
}
