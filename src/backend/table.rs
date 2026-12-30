//! Shared direct-backend ABI for runtime/ax_table.c.
use crate::ast::{FieldDef, Item, Module, TableDef, TypeExpr};
use crate::frontend::fn_key::{self, FnKey};
use crate::opt::ssa::{SsaLowering, SsaOp, SsaTableOp, ValueId};
use crate::util::sha256::sha256_bytes;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

fn definitions(m: &Module) -> impl Iterator<Item = &TableDef> {
    m.items.iter().filter_map(|item| match item {
        Item::Table(t) => Some(t),
        _ => None,
    })
}

/// A row keeps one word for each column and owns nothing: a container would be gone with the
/// function that made it.
pub(super) fn check_column(t: &TableDef, field: &FieldDef, ty: &TypeExpr) -> Result<(), String> {
    use TypeExpr::*;
    let is_word = |ty: &TypeExpr| matches!(ty, U64 | I64 | Key(_) | F64 | Bool | Str);
    if is_word(ty) || matches!(ty, Union(types) if types.iter().all(is_word)) {
        return Ok(());
    }
    Err(format!(
        "line {}: a compiled program cannot keep a `{}` in the table column {}.{}; a column holds a number, a `bool`, a `str` or a key",
        field.span.line,
        ty.display(),
        t.name,
        field.name
    ))
}

// The normal key includes referenced definitions but an unrelated table can
// shift a dense ID too. Keep disk and incremental caches on the same key.
pub(super) fn codegen_keys(m: &Module, pure: impl Fn(&str) -> bool) -> Vec<FnKey<'_>> {
    let mut keys = fn_key::codegen_keys(m, pure);
    let mut names = Vec::new();
    for t in definitions(m) {
        names.extend_from_slice(t.name.as_bytes());
        names.push(0);
    }
    if !names.is_empty() {
        let mut bytes = [0; 64];
        bytes[..32].copy_from_slice(&sha256_bytes(&names));
        for key in &mut keys {
            bytes[32..].copy_from_slice(&key.key);
            key.key = sha256_bytes(&bytes);
        }
    }
    keys
}

#[derive(Clone)]
pub(super) struct Tables(Arc<HashMap<String, (u64, TableDef)>>);

#[derive(Clone, Copy)]
pub(crate) enum Word {
    Imm(u64),
    Val(ValueId),
}

pub(crate) struct TableCall {
    pub symbol: &'static str,
    pub args: Vec<Word>,
    // If present, a pointer to this stack buffer is the final argument.
    pub buffer: Option<Vec<Word>>,
}

impl Tables {
    // Detached HTTP workers cannot borrow the JIT entry's table set. Functions
    // taking a code address always go through the full JIT linker, including
    // daemon cache misses. Inspect the resolved handlers before relocation.
    pub(super) fn check_jit_handlers(
        &self,
        module: &Module,
        addresses: &[(usize, String)],
    ) -> Result<(), String> {
        if self.0.is_empty()
            || addresses.is_empty()
            || !module.items.iter().any(
                |item| matches!(item, Item::ExternFn(f) if f.name == "axiom_http_router_route_fn"),
            )
        {
            return Ok(());
        }
        let functions: HashMap<_, _> = module
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(f) => Some((f.name.as_str(), f)),
                _ => None,
            })
            .collect();
        let lowering = SsaLowering::new(module);
        let mut seen = HashSet::new();
        let mut counter = 0;
        for (_, name) in addresses {
            // The same relocation list also carries structured task workers.
            let Some(&handler) = functions.get(name.as_str()) else {
                continue;
            };
            if handler.ret_ty != TypeExpr::Str
                || handler.params.len() != 2
                || handler.params.iter().any(|p| p.ty != TypeExpr::Str)
            {
                continue;
            }
            let mut pending = vec![handler];
            while let Some(f) = pending.pop() {
                if !seen.insert(&f.name) {
                    continue;
                }
                let (body, workers) = lowering.lower_full_native(f, &mut counter)?;
                for inst in std::iter::once(body)
                    .chain(workers)
                    .flat_map(|body| body.blocks)
                    .flat_map(|block| block.insts)
                {
                    match inst.op {
                        SsaOp::TableOp(_) => return Err(format!(
                            "JIT cannot run HttpRouter.route_fn handler '{name}' because '{0}' accesses a table on a detached thread. Build with --fast or --target native instead.",
                            f.name
                        )),
                        SsaOp::Call { callee, .. } | SsaOp::FnAddr(callee) => {
                            if let Some(&target) = functions.get(callee.as_str()) {
                                pending.push(target);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn new(m: &Module) -> Result<Self, String> {
        let mut tables = HashMap::new();
        for (id, t) in definitions(m).enumerate() {
            for field in &t.fields {
                check_column(t, field, &field.ty)?;
            }
            tables.insert(t.name.clone(), (id as u64, t.clone()));
        }
        Ok(Self(Arc::new(tables)))
    }

    pub(super) fn plan(&self, op: &SsaTableOp) -> Result<TableCall, String> {
        use SsaTableOp::*;
        use Word::*;
        let name = match op {
            Load { table, .. }
            | Store { table, .. }
            | Insert { table, .. }
            | Len { table }
            | Clear { table }
            | Reserve { table, .. }
            | FillSeq { table, .. }
            | Sum { table, .. }
            | AddAll { table, .. } => table,
            MapGpu { .. } | MapReduceSumGpu { .. } | GpuApply { .. } | GpuApply2 { .. } => {
                return Err(
                    "--fast does not support GPU table operations, use the LLVM backend".into(),
                )
            }
        };
        let (id, def) = self
            .0
            .get(name)
            .ok_or_else(|| format!("unknown table {name}"))?;
        let column = |field: &str| {
            def.fields
                .iter()
                .position(|f| f.name == field)
                .ok_or_else(|| format!("unknown column {name}.{field}"))
        };
        let mut args = vec![Imm(*id), Imm(def.fields.len() as u64)];
        let mut buffer = None;
        let symbol = match op {
            Load { key, field, .. } => {
                args.extend([Imm(column(field)? as u64), Val(*key)]);
                "axiom_table_load"
            }
            Store {
                key, field, val, ..
            } => {
                args.extend([Imm(column(field)? as u64), Val(*key), Val(*val)]);
                "axiom_table_store"
            }
            Insert { args: row, .. } => {
                if row.len() != def.fields.len() {
                    return Err(format!("wrong column count for {name}.insert"));
                }
                buffer = Some(row.iter().copied().map(Val).collect());
                "axiom_table_insert"
            }
            Len { .. } => "axiom_table_len",
            Clear { .. } => "axiom_table_clear",
            Reserve { cap, .. } => {
                args.push(Val(*cap));
                "axiom_table_reserve"
            }
            FillSeq { n, start, .. } => {
                args.extend([Val(*n), Val(*start)]);
                buffer = Some(
                    def.fields
                        .iter()
                        .map(|field| {
                            Imm(match field.ty {
                                TypeExpr::Str => 1,
                                TypeExpr::Bool | TypeExpr::F64 => 2,
                                _ => 0,
                            })
                        })
                        .collect(),
                );
                "axiom_table_fill_seq"
            }
            Sum { col, .. } | AddAll { col, .. } => {
                let c = column(col)?;
                if !matches!(
                    def.fields[c].ty,
                    TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Key(_)
                ) {
                    return Err(format!(
                        "--fast: sum and add_all require an integer column, got {name}.{col}"
                    ));
                }
                args.push(Imm(c as u64));
                if let AddAll { delta, .. } = op {
                    args.push(Val(*delta));
                    "axiom_table_add_all"
                } else {
                    "axiom_table_sum"
                }
            }
            _ => unreachable!(),
        };
        Ok(TableCall {
            symbol,
            args,
            buffer,
        })
    }
}
