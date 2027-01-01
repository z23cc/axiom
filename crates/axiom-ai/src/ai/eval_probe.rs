//! Unison-inspired hash-cached pure expression evaluation & inline `//>` watch probes.
//!
//! Watch expressions must be statically pure (zero host effects, zero `extern fn` FFI calls,
//! zero concurrent spawns or tier RPCs). Each expression is content-addressed by its α-equivalent
//! transitive AST digest (`fn_key::test_keys`), evaluated via incremental native JIT (for scalar
//! results) or the deterministic interpreter (for rich values like strings, structs, enums, and
//! vectors), and cached in memory and/or sealed `.axiom/eval_cache.tsv`.

use crate::ast::{Block, FnDef, Item, Module, Stmt, TestDef, TypeExpr};
use crate::backend::inc_jit::IncrementalJitEngine;
use crate::check::check_module;
use crate::frontend::fn_key::{Digest, test_keys};
use crate::parser::parse_expr_str;
use crate::sha256::to_hex;
use crate::stdlib::with_referenced_stdlib;
use crate::verify::builtins::builtin_effects;
use crate::verify::expr_ty::DeclaredTypes;
use crate::verify::test_cache::{EvalCache, is_deterministic_pure_block};
use axiom_core::runtime::{Interpreter, Outcome};
use serde::{Deserialize, Serialize};
use std::time::Instant;

const EVAL_ENTRY: &str = "$eval_probe";
const EVAL_SEED: u64 = 0xA10_E7A1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalProbeResult {
    pub ok: bool,
    pub expr: String,
    pub value: String,
    pub ty: String,
    pub hash: String,
    pub cached: bool,
    pub engine: String,
    pub elapsed_us: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchProbeResult {
    pub line: usize,
    pub expr: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    pub cached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    pub elapsed_us: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Extract all Unison-style watch expressions (`//> <expr>`) from a source file as `(1-based line, expr)`.
pub fn extract_watch_probes(src: &str) -> Vec<(usize, String)> {
    src.lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let trimmed = line.trim();
            let expr = trimmed.strip_prefix("//>")?.trim();
            (!expr.is_empty()).then(|| (idx + 1, expr.to_owned()))
        })
        .collect()
}

fn eval_probe_digest(module: &Module, block: &Block) -> Digest {
    let mut probe_mod = module.clone();
    probe_mod.items.push(Item::Test(TestDef {
        name: EVAL_ENTRY.to_owned(),
        origin_module: Some(module.name.clone()),
        body: block.clone(),
        span: block.span,
    }));
    test_keys(&probe_mod).pop().map_or([0u8; 32], |k| k.key)
}

fn check_pure_probe(module: &Module, block: &Block) -> Result<(), String> {
    if !is_deterministic_pure_block(module, Some(&module.name), block, block.span) {
        return Err(
            "IMPURE_WATCH_EXPRESSION: watch/eval expressions must be pure (zero host effects, extern fn, or spawn)"
                .into(),
        );
    }
    let built_in = builtin_effects();
    let tables: Vec<String> = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Table(t) if !built_in.contains(t.name.as_str()) => Some(t.name.clone()),
            _ => None,
        })
        .collect();
    let mut normalized = block.clone();
    if let Some(last) = normalized.tail.take() {
        let last_span = last.span();
        normalized.stmts.push(Stmt::ExprStmt {
            expr: *last,
            span: last_span,
        });
    }
    let mut probe_fn = FnDef::of_body(EVAL_ENTRY.to_owned(), &module.name, normalized, block.span);
    probe_fn.uses = tables;
    let mut probe_mod = module.clone();
    probe_mod.items.push(Item::Fn(probe_fn));
    let res = check_module(&probe_mod);
    if let Some(err) = res.diagnostics.iter().find(|d| d.severity == "ERROR") {
        return Err(format!("[{}] {}: {}", err.code, err.symbol, err.message));
    }
    Ok(())
}

/// Evaluate a pure Axiom expression against `module` with α-equivalent content-addressed caching.
pub fn eval_pure_expr(
    module: &Module,
    expr_src: &str,
    cache: Option<&mut EvalCache>,
    jit: Option<&mut IncrementalJitEngine>,
) -> Result<EvalProbeResult, String> {
    let t0 = Instant::now();
    let expr = parse_expr_str(expr_src).map_err(|e| format!("EVAL_PARSE_ERROR: {}", e.message))?;
    let span = expr.span();
    let block = Block {
        stmts: Vec::new(),
        tail: Some(Box::new(expr.clone())),
        span,
    };

    // Always verify purity and static safety first (pure Rust Tier 0, zero Z3 / runtime cost).
    check_pure_probe(module, &block)?;

    let key = eval_probe_digest(module, &block);
    let hash = to_hex(&key);
    if let Some(hit) = cache.as_ref().and_then(|c| c.get(&key)) {
        return Ok(EvalProbeResult {
            ok: true,
            expr: expr_src.to_owned(),
            value: hit.value.clone(),
            ty: hit.ty.clone(),
            hash,
            cached: true,
            engine: "cache".to_owned(),
            elapsed_us: t0.elapsed().as_micros(),
        });
    }

    let linked = with_referenced_stdlib(module);
    let types = DeclaredTypes::of(&linked);
    let ret_ty = types.expr_ty(&expr, &|_| None).unwrap_or(TypeExpr::Unit);
    let ty_display = ret_ty.display();

    let built_in = builtin_effects();
    let tables: Vec<String> = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Table(t) if !built_in.contains(t.name.as_str()) => Some(t.name.clone()),
            _ => None,
        })
        .collect();
    let mut probe_fn = FnDef::of_body(EVAL_ENTRY.to_owned(), &module.name, block, span);
    probe_fn.ret_ty = ret_ty.clone();
    probe_fn.uses = tables;
    let mut exec_mod = module.clone();
    exec_mod.items.push(Item::Fn(probe_fn));

    let has_tables = exec_mod.items.iter().any(|i| matches!(i, Item::Table(_)));
    let jit_scalar = matches!(
        ret_ty,
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool
    );

    let (value_str, engine) = if let (Some(jit_engine), true, false) = (jit, jit_scalar, has_tables)
        && let Ok(run) = jit_engine.run_incremental_entry(&exec_mod, EVAL_ENTRY)
    {
        (run.value.display(), "jit")
    } else {
        let mut vm = Interpreter::new(&exec_mod, EVAL_SEED);
        match vm.run_entry(EVAL_ENTRY, &mut []) {
            Outcome::Value(val) => (val.display(), "interp"),
            Outcome::Fault(fault) | Outcome::Rejected(fault) | Outcome::Inconclusive(fault) => {
                return Err(format!("EVAL_RUNTIME_FAULT: {}", fault.display()));
            }
            Outcome::Exit(code) => {
                return Err(format!("EVAL_EXITED: process exit({code})"));
            }
        }
    };

    if let Some(c) = cache {
        c.record(&key, &ty_display, &value_str);
    }

    Ok(EvalProbeResult {
        ok: true,
        expr: expr_src.to_owned(),
        value: value_str,
        ty: ty_display,
        hash,
        cached: false,
        engine: engine.to_owned(),
        elapsed_us: t0.elapsed().as_micros(),
    })
}

/// Evaluate all `//> <expr>` watch comments found in `src` against `module`.
pub fn eval_watch_probes(
    module: &Module,
    src: &str,
    mut cache: Option<&mut EvalCache>,
    mut jit: Option<&mut IncrementalJitEngine>,
) -> Vec<WatchProbeResult> {
    let mut out = Vec::new();
    for (line, expr) in extract_watch_probes(src) {
        let t0 = Instant::now();
        match eval_pure_expr(module, &expr, cache.as_deref_mut(), jit.as_deref_mut()) {
            Ok(res) => out.push(WatchProbeResult {
                line,
                expr,
                ok: true,
                value: Some(res.value),
                ty: Some(res.ty),
                hash: Some(res.hash),
                cached: res.cached,
                engine: Some(res.engine),
                elapsed_us: res.elapsed_us,
                error: None,
            }),
            Err(err) => out.push(WatchProbeResult {
                line,
                expr,
                ok: false,
                value: None,
                ty: None,
                hash: None,
                cached: false,
                engine: None,
                elapsed_us: t0.elapsed().as_micros(),
                error: Some(err),
            }),
        }
    }
    out
}
