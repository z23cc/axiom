//! AI-Native 4.5 Static & Live Native Memory Profiler (`axiom profile --mem` / MCP `axiom_profile_mem`).
//!
//! Combines:
//!   1. **Static Memory Architecture Analysis** on the real `specialize_module` pipeline:
//!      - Auto-SoA `Vec<Struct>` count & dead-column DCE savings
//!      - Escape-Analysis Auto-Arena promotion (function-level & per-iteration loop arenas)
//!      - Deterministic MVS auto-drop count & zero-copy `take` ownership moves
//!      - On-demand Metal/Foundation linking status (avoiding ~12 MB baseline RSS on CPU code)
//!      - Per-function allocation site audit + actionable hints (`with_capacity`, `StrBuf`, etc.)
//!   2. **Live Hardware OS Measurement** (when `measure_live` is enabled and `main()` exists):
//!      - Exact OS `max_rss_bytes` & `peak_footprint_bytes` via `/usr/bin/time -l` (macOS) / `-v` (Linux)
//!      - Compiled binary size (`binary_bytes`) & wall runtime (`exec_us`)
//!      - Native JIT `Mem.live_allocs()` / `Mem.freed_allocs()` leak delta (`live_allocs_delta == 0`!)

use crate::ast::*;
use crate::backend::codegen_llvm::{compile_to_native, emit_llvm_ir};
use crate::backend::codegen_x86_64::jit_run_native;
use crate::backend::jit_rt::{axiom_mem_freed_allocs, axiom_mem_live_allocs};
use crate::backend::worker::Running;
use crate::json::esc;
use crate::opt::mono::specialize_module;
use crate::opt::soa_vec::{name_in_columns, vector_of_column};
use crate::opt::unique_names::source_name;
use crate::parser::parse_module;
use crate::smt::{verify_module, VerifyStatus};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static PROFILE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct FnMemProfile {
    pub fn_name: String,
    pub fn_arena_promoted: bool,
    pub loop_arenas_promoted: usize,
    pub auto_drops: usize,
    pub alloc_sites: Vec<String>,
    pub hints: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LiveMemSample {
    pub binary_bytes: u64,
    pub max_rss_bytes: Option<u64>,
    pub peak_footprint_bytes: Option<u64>,
    pub exec_us: u64,
    pub exit_ok: bool,
    pub jit_live_allocs_delta: Option<i64>,
    pub jit_freed_allocs_delta: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct MemProfileReport {
    pub module_name: String,
    pub soa_vecs_lowered: usize,
    pub soa_dead_cols_eliminated: usize,
    pub auto_arenas_promoted: usize,
    pub auto_drops_inserted: usize,
    pub ownership_moves_tracked: usize,
    pub metal_linked: bool,
    pub functions: Vec<FnMemProfile>,
    pub hints: Vec<String>,
    pub live: Option<LiveMemSample>,
}

fn is_stdlib_fn(f: &FnDef) -> bool {
    f.origin_module
        .as_deref()
        .is_some_and(|o| o.starts_with("<stdlib>/"))
        || f.name.starts_with("__ax_")
}

#[allow(clippy::too_many_arguments)]
fn scan_block_mem(
    blk: &Block,
    in_loop: bool,
    loop_arenas: &mut usize,
    auto_drops: &mut usize,
    alloc_sites: &mut Vec<String>,
    loop_vec_push: &mut BTreeSet<String>,
    prealloc_vecs: &mut BTreeSet<String>,
    loop_str_concat: &mut bool,
    loop_map_set: &mut BTreeSet<String>,
    prealloc_maps: &mut BTreeSet<String>,
) {
    for st in &blk.stmts {
        match st {
            Stmt::Let { name, value, .. } => {
                if let Expr::MethodCall {
                    receiver, method, ..
                } = value
                {
                    if (receiver == "Vec" || receiver.starts_with("Vec<"))
                        && method.starts_with("with_capacity")
                    {
                        prealloc_vecs.insert(name.clone());
                    }
                    if (receiver == "Map" || receiver == "StrMap" || receiver.starts_with("Map<"))
                        && method.starts_with("with_capacity")
                    {
                        prealloc_maps.insert(name.clone());
                    }
                }
                scan_expr_mem(
                    value,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
            Stmt::Assign { value, .. } | Stmt::ExprStmt { expr: value, .. } => {
                scan_expr_mem(
                    value,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
            Stmt::Return { value: Some(v), .. }
            | Stmt::Fail {
                message: Some(v), ..
            } => {
                scan_expr_mem(
                    v,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                scan_expr_mem(
                    cond,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
                scan_block_mem(
                    then_blk,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
                if let Some(eb) = else_blk {
                    scan_block_mem(
                        eb,
                        in_loop,
                        loop_arenas,
                        auto_drops,
                        alloc_sites,
                        loop_vec_push,
                        prealloc_vecs,
                        loop_str_concat,
                        loop_map_set,
                        prealloc_maps,
                    );
                }
            }
            Stmt::While { cond, body, .. } => {
                scan_expr_mem(
                    cond,
                    true,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
                scan_block_mem(
                    body,
                    true,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
            Stmt::ForRange {
                start, end, body, ..
            }
            | Stmt::ParFor {
                start, end, body, ..
            } => {
                scan_expr_mem(
                    start,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
                scan_expr_mem(
                    end,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
                scan_block_mem(
                    body,
                    true,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
            Stmt::ForIn { iter, body, .. } => {
                scan_expr_mem(
                    iter,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
                scan_block_mem(
                    body,
                    true,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
            Stmt::Arena { body, .. } => {
                if in_loop {
                    *loop_arenas += 1;
                }
                scan_block_mem(
                    body,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } => {
                scan_block_mem(
                    body,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
            _ => {}
        }
    }
    if let Some(t) = &blk.tail {
        scan_expr_mem(
            t,
            in_loop,
            loop_arenas,
            auto_drops,
            alloc_sites,
            loop_vec_push,
            prealloc_vecs,
            loop_str_concat,
            loop_map_set,
            prealloc_maps,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_expr_mem(
    e: &Expr,
    in_loop: bool,
    loop_arenas: &mut usize,
    auto_drops: &mut usize,
    alloc_sites: &mut Vec<String>,
    loop_vec_push: &mut BTreeSet<String>,
    prealloc_vecs: &mut BTreeSet<String>,
    loop_str_concat: &mut bool,
    loop_map_set: &mut BTreeSet<String>,
    prealloc_maps: &mut BTreeSet<String>,
) {
    match e {
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            if method == "__drop" {
                *auto_drops += 1;
            } else if method == "reserve" {
                prealloc_vecs.insert(receiver.clone());
                prealloc_maps.insert(receiver.clone());
            } else if in_loop && method == "push" {
                loop_vec_push.insert(receiver.clone());
            } else if in_loop && method == "set" && args.len() == 2 {
                loop_map_set.insert(receiver.clone());
            }
            match (receiver.as_str(), method.as_str()) {
                ("Vec" | "Map" | "StrMap" | "StrBuf" | "Channel" | "Tensor", m)
                    if m == "new"
                        || m.starts_with("new_")
                        || m.starts_with("with_capacity")
                        || m == "zeros"
                        || m == "fill"
                        || m == "arange" =>
                {
                    alloc_sites.push(format!("{receiver}.{m}"));
                }
                (r, m)
                    if (r.starts_with("Vec<")
                        || r.starts_with("Map<")
                        || r.starts_with("Channel<"))
                        && (m == "new" || m == "with_capacity") =>
                {
                    alloc_sites.push(format!("{r}.{m}"));
                }
                ("Str", m @ ("concat" | "slice" | "trim" | "replace" | "split")) => {
                    alloc_sites.push(format!("Str.{m}"));
                    if in_loop && m == "concat" {
                        *loop_str_concat = true;
                    }
                }
                (_, m @ ("keys" | "values")) => {
                    alloc_sites.push(format!("{receiver}.{m}"));
                }
                _ => {}
            }
            for a in args {
                scan_expr_mem(
                    &a.expr,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            scan_expr_mem(
                receiver,
                in_loop,
                loop_arenas,
                auto_drops,
                alloc_sites,
                loop_vec_push,
                prealloc_vecs,
                loop_str_concat,
                loop_map_set,
                prealloc_maps,
            );
            for a in args {
                scan_expr_mem(
                    &a.expr,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
        }
        Expr::Call { args, .. } => {
            for a in args {
                scan_expr_mem(
                    &a.expr,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            scan_expr_mem(
                lhs,
                in_loop,
                loop_arenas,
                auto_drops,
                alloc_sites,
                loop_vec_push,
                prealloc_vecs,
                loop_str_concat,
                loop_map_set,
                prealloc_maps,
            );
            scan_expr_mem(
                rhs,
                in_loop,
                loop_arenas,
                auto_drops,
                alloc_sites,
                loop_vec_push,
                prealloc_vecs,
                loop_str_concat,
                loop_map_set,
                prealloc_maps,
            );
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => {
            scan_expr_mem(
                expr,
                in_loop,
                loop_arenas,
                auto_drops,
                alloc_sites,
                loop_vec_push,
                prealloc_vecs,
                loop_str_concat,
                loop_map_set,
                prealloc_maps,
            );
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            for (_, fe) in fields {
                scan_expr_mem(
                    fe,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
        }
        Expr::VecLit { elems, .. } => {
            alloc_sites.push("VecLit".into());
            for el in elems {
                scan_expr_mem(
                    el,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
        }
        Expr::FormatStr { parts, .. } => {
            for p in parts {
                if let FormatPart::Expr(ex) = p {
                    scan_expr_mem(
                        ex,
                        in_loop,
                        loop_arenas,
                        auto_drops,
                        alloc_sites,
                        loop_vec_push,
                        prealloc_vecs,
                        loop_str_concat,
                        loop_map_set,
                        prealloc_maps,
                    );
                }
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            scan_expr_mem(
                cond,
                in_loop,
                loop_arenas,
                auto_drops,
                alloc_sites,
                loop_vec_push,
                prealloc_vecs,
                loop_str_concat,
                loop_map_set,
                prealloc_maps,
            );
            scan_block_mem(
                then_blk,
                in_loop,
                loop_arenas,
                auto_drops,
                alloc_sites,
                loop_vec_push,
                prealloc_vecs,
                loop_str_concat,
                loop_map_set,
                prealloc_maps,
            );
            scan_block_mem(
                else_blk,
                in_loop,
                loop_arenas,
                auto_drops,
                alloc_sites,
                loop_vec_push,
                prealloc_vecs,
                loop_str_concat,
                loop_map_set,
                prealloc_maps,
            );
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            scan_expr_mem(
                scrutinee,
                in_loop,
                loop_arenas,
                auto_drops,
                alloc_sites,
                loop_vec_push,
                prealloc_vecs,
                loop_str_concat,
                loop_map_set,
                prealloc_maps,
            );
            for a in arms {
                scan_expr_mem(
                    &a.body,
                    in_loop,
                    loop_arenas,
                    auto_drops,
                    alloc_sites,
                    loop_vec_push,
                    prealloc_vecs,
                    loop_str_concat,
                    loop_map_set,
                    prealloc_maps,
                );
            }
        }
        _ => {}
    }
}

fn count_soa_dead_cols(orig: &Module, spec: &Module) -> usize {
    let mut struct_field_counts: BTreeMap<String, usize> = BTreeMap::new();
    for it in &orig.items {
        if let Item::Struct(s) = it {
            struct_field_counts.insert(s.name.clone(), s.fields.len());
        }
    }
    let mut total_expected = 0usize;
    let mut total_kept = 0usize;
    for it in &orig.items {
        if let Item::Fn(f) = it {
            if is_stdlib_fn(f) {
                continue;
            }
            let mut orig_soa_vars: Vec<(String, usize)> = Vec::new();
            collect_soa_vec_vars(&f.body, &struct_field_counts, &mut orig_soa_vars);
            if orig_soa_vars.is_empty() {
                continue;
            }
            if let Some(Item::Fn(sf)) = spec
                .items
                .iter()
                .find(|x| matches!(x, Item::Fn(ff) if ff.name == f.name))
            {
                let mut kept_cols: BTreeSet<String> = BTreeSet::new();
                collect_soa_col_lets(&sf.body, &mut kept_cols);
                let mut kept: BTreeMap<(&str, usize), usize> = BTreeMap::new();
                for (vector, number) in kept_cols.iter().filter_map(|c| vector_of_column(c)) {
                    let name = name_in_columns(source_name(vector));
                    *kept.entry((name, number)).or_default() += 1;
                }
                for (vname, fcnt) in &orig_soa_vars {
                    // Vectors with one name have their numbers in the order of the source.
                    let name = name_in_columns(vname);
                    let vector = kept.range((name, 0)..=(name, usize::MAX)).next();
                    let Some((vector, k)) = vector.map(|(vector, k)| (*vector, *k)) else {
                        continue;
                    };
                    kept.remove(&vector);
                    if k <= *fcnt {
                        total_expected += fcnt;
                        total_kept += k;
                    }
                }
            }
        }
    }
    total_expected.saturating_sub(total_kept)
}

fn collect_soa_vec_vars(
    blk: &Block,
    struct_field_counts: &BTreeMap<String, usize>,
    out: &mut Vec<(String, usize)>,
) {
    for st in &blk.stmts {
        match st {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let mut sname = None;
                if let Some(TypeExpr::Named(n)) = ty {
                    if let Some(inner) = n.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                        if struct_field_counts.contains_key(inner) {
                            sname = Some(inner.to_string());
                        }
                    }
                }
                if sname.is_none() {
                    if let Expr::MethodCall { receiver, .. } = value {
                        if let Some(inner) = receiver
                            .strip_prefix("Vec<")
                            .and_then(|s| s.strip_suffix('>'))
                        {
                            if struct_field_counts.contains_key(inner) {
                                sname = Some(inner.to_string());
                            }
                        }
                    }
                }
                if let Some(sn) = sname {
                    if let Some(&fc) = struct_field_counts.get(&sn) {
                        out.push((name.clone(), fc));
                    }
                }
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                collect_soa_vec_vars(then_blk, struct_field_counts, out);
                if let Some(eb) = else_blk {
                    collect_soa_vec_vars(eb, struct_field_counts, out);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::Arena { body, .. } => {
                collect_soa_vec_vars(body, struct_field_counts, out);
            }
            _ => {}
        }
    }
}

fn collect_soa_col_lets(blk: &Block, out: &mut BTreeSet<String>) {
    for st in &blk.stmts {
        match st {
            Stmt::Let { name, .. } if name.starts_with("__soa_") => {
                out.insert(name.clone());
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                collect_soa_col_lets(then_blk, out);
                if let Some(eb) = else_blk {
                    collect_soa_col_lets(eb, out);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::Arena { body, .. } => {
                collect_soa_col_lets(body, out);
            }
            _ => {}
        }
    }
}

fn ir_needs_metal(ir: &str) -> bool {
    ir.lines().any(|line| {
        let trimmed = line.trim_start();
        !trimmed.starts_with("declare ")
            && (trimmed.contains("@axiom_gpu_")
                || trimmed.contains("@axiom_tensor_")
                || trimmed.contains("@axiom_gguf_")
                || trimmed.contains("@axiom_kv_"))
    })
}

fn parse_time_metrics(stderr: &str) -> (Option<u64>, Option<u64>) {
    let mut rss = None;
    let mut footprint = None;
    for line in stderr.lines() {
        let trimmed = line.trim();
        // macOS `/usr/bin/time -l`: `<bytes>  maximum resident set size`
        if trimmed.ends_with("maximum resident set size") {
            if let Some(first) = trimmed.split_whitespace().next() {
                rss = first.parse::<u64>().ok();
            }
        } else if trimmed.ends_with("peak memory footprint") {
            if let Some(first) = trimmed.split_whitespace().next() {
                footprint = first.parse::<u64>().ok();
            }
        } else if let Some(rest) = trimmed.strip_prefix("Maximum resident set size (kbytes):") {
            // Linux GNU `/usr/bin/time -v` reports KB
            if let Ok(kb) = rest.trim().parse::<u64>() {
                rss = Some(kb * 1024);
            }
        }
    }
    (rss, footprint)
}

fn measure_live_memory(m: &Module, proven_fns: &BTreeSet<String>) -> Option<LiveMemSample> {
    let has_zero_arg_main = m
        .items
        .iter()
        .any(|it| matches!(it, Item::Fn(f) if f.name == "main" && f.params.is_empty()));
    if !has_zero_arg_main {
        return None;
    }

    // 1. Compile to a temporary native binary. Only the program counts for its time limit.
    let seq = PROFILE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let bin_path =
        std::env::temp_dir().join(format!("axiom_mem_prof_{}_{}", std::process::id(), seq));
    let compiled = compile_to_native(m, proven_fns, &bin_path, false);

    // 2. Measure native JIT tracked heap leak delta (`Mem.live_allocs()` / `Mem.freed_allocs()`).
    let (jit_live_delta, jit_freed_delta) = {
        let live_before = unsafe { axiom_mem_live_allocs() } as i64;
        let freed_before = unsafe { axiom_mem_freed_allocs() };
        let _running = Running::start();
        match jit_run_native(m) {
            Ok(_) => {
                let live_after = unsafe { axiom_mem_live_allocs() } as i64;
                let freed_after = unsafe { axiom_mem_freed_allocs() };
                (
                    Some(live_after - live_before),
                    Some(freed_after.saturating_sub(freed_before)),
                )
            }
            Err(_) => (None, None),
        }
    };

    // 3. Run the binary under OS `/usr/bin/time`.
    if compiled.is_err() {
        let _ = fs::remove_file(&bin_path);
        return Some(LiveMemSample {
            binary_bytes: 0,
            max_rss_bytes: None,
            peak_footprint_bytes: None,
            exec_us: 0,
            exit_ok: false,
            jit_live_allocs_delta: jit_live_delta,
            jit_freed_allocs_delta: jit_freed_delta,
        });
    }
    let binary_bytes = fs::metadata(&bin_path).map(|md| md.len()).unwrap_or(0);
    let time_flag = if cfg!(target_os = "macos") {
        "-l"
    } else {
        "-v"
    };
    let running = Running::start();
    let t0 = Instant::now();
    let run_out = Command::new("/usr/bin/time")
        .arg(time_flag)
        .arg(&bin_path)
        .output();
    drop(running);
    let exec_us = t0.elapsed().as_micros() as u64;
    let _ = fs::remove_file(&bin_path);

    match run_out {
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let (max_rss_bytes, peak_footprint_bytes) = parse_time_metrics(&stderr);
            Some(LiveMemSample {
                binary_bytes,
                max_rss_bytes,
                peak_footprint_bytes,
                exec_us,
                exit_ok: out.status.success(),
                jit_live_allocs_delta: jit_live_delta,
                jit_freed_allocs_delta: jit_freed_delta,
            })
        }
        Err(_) => Some(LiveMemSample {
            binary_bytes,
            max_rss_bytes: None,
            peak_footprint_bytes: None,
            exec_us,
            exit_ok: false,
            jit_live_allocs_delta: jit_live_delta,
            jit_freed_allocs_delta: jit_freed_delta,
        }),
    }
}

pub fn profile_memory_module(m: &Module, measure_live: bool) -> Result<MemProfileReport, String> {
    let mut spec = m.clone();
    let stats = specialize_module(&mut spec);
    let soa_dead_cols_eliminated = count_soa_dead_cols(m, &spec);

    let proven_fns: BTreeSet<String> = verify_module(m)
        .into_iter()
        .filter(|v| v.status == VerifyStatus::Proven)
        .map(|v| v.fn_name)
        .collect();

    let metal_linked = emit_llvm_ir(m, &proven_fns)
        .map(|(ir, ..)| ir_needs_metal(&ir))
        .unwrap_or(false);

    let mut functions = Vec::new();
    let mut global_hints = Vec::new();

    for it in &spec.items {
        let Item::Fn(f) = it else { continue };
        if is_stdlib_fn(f) {
            continue;
        }
        let fn_arena_promoted = f.body.stmts.len() == 1
            && f.body.tail.is_none()
            && matches!(f.body.stmts.first(), Some(Stmt::Arena { .. }));
        let mut loop_arenas_promoted = 0usize;
        let mut auto_drops = 0usize;
        let mut alloc_sites = Vec::new();
        let mut loop_vec_push = BTreeSet::new();
        let mut prealloc_vecs = BTreeSet::new();
        let mut loop_str_concat = false;
        let mut loop_map_set = BTreeSet::new();
        let mut prealloc_maps = BTreeSet::new();

        scan_block_mem(
            &f.body,
            false,
            &mut loop_arenas_promoted,
            &mut auto_drops,
            &mut alloc_sites,
            &mut loop_vec_push,
            &mut prealloc_vecs,
            &mut loop_str_concat,
            &mut loop_map_set,
            &mut prealloc_maps,
        );

        let mut fn_hints = Vec::new();
        for v in &loop_vec_push {
            if !prealloc_vecs.contains(v) && !v.starts_with("__soa_") {
                fn_hints.push(format!(
                    "Pre-allocate `{v}` with `Vec.with_capacity(n)` or `{v}.reserve(n)` to avoid geometric reallocations"
                ));
            }
        }
        for mp in &loop_map_set {
            if !prealloc_maps.contains(mp) && !mp.starts_with("__map_lit_") {
                fn_hints.push(format!(
                    "Pre-size `{mp}` with `Map.with_capacity(n)` or `{mp}.reserve(n)` to prevent SwissTable rehashes"
                ));
            }
        }
        if loop_str_concat && loop_arenas_promoted == 0 && !fn_arena_promoted {
            fn_hints.push(
                "Loop calls `Str.concat` without Auto-Arena; use `StrBuf.with_capacity(...)` for O(n) zero-copy string building".into()
            );
        }
        for h in &fn_hints {
            global_hints.push(format!("{}: {}", f.name, h));
        }

        alloc_sites.sort();
        alloc_sites.dedup();

        functions.push(FnMemProfile {
            fn_name: f.name.clone(),
            fn_arena_promoted,
            loop_arenas_promoted,
            auto_drops,
            alloc_sites,
            hints: fn_hints,
        });
    }

    if stats.vector_fills_presized > 0 {
        global_hints.push(format!(
            "Compiler applied Vec.with_capacity to {} bounded fill loop(s)",
            stats.vector_fills_presized
        ));
    }
    if soa_dead_cols_eliminated > 0 {
        global_hints.push(format!(
            "Auto-SoA DCE eliminated {} dead struct column(s) at compile time",
            soa_dead_cols_eliminated
        ));
    }
    if !metal_linked {
        global_hints
            .push("On-demand Metal/Foundation linking skipped (~12 MB baseline RSS saved)".into());
    }

    let live = if measure_live {
        measure_live_memory(m, &proven_fns)
    } else {
        None
    };

    Ok(MemProfileReport {
        module_name: m.name.clone(),
        soa_vecs_lowered: stats.soa_vecs_lowered,
        soa_dead_cols_eliminated,
        auto_arenas_promoted: stats.auto_arenas_promoted,
        auto_drops_inserted: stats.auto_drops_inserted,
        ownership_moves_tracked: stats.ownership_moves_tracked,
        metal_linked,
        functions,
        hints: global_hints,
        live,
    })
}

pub fn profile_memory_source(src: &str, measure_live: bool) -> Result<MemProfileReport, String> {
    let m = parse_module(src).map_err(|e| format!("parse error: {}", e.message))?;
    profile_memory_module(&m, measure_live)
}

pub fn render_mem_profile_human(r: &MemProfileReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "=== Axiom Memory Profile: module `{}` ===\n",
        r.module_name
    ));
    out.push_str(&format!(
        "  Static Memory Passes : Auto-SoA={} (dead cols DCE={}) | Auto-Arena={} | MVS Drops={} | Moves={} | Metal Linked={}\n",
        r.soa_vecs_lowered,
        r.soa_dead_cols_eliminated,
        r.auto_arenas_promoted,
        r.auto_drops_inserted,
        r.ownership_moves_tracked,
        r.metal_linked
    ));
    if let Some(ref lv) = r.live {
        let rss_s = lv
            .max_rss_bytes
            .map(|b| format!("{:.2} MB ({} B)", b as f64 / (1024.0 * 1024.0), b))
            .unwrap_or_else(|| "n/a".into());
        let fp_s = lv
            .peak_footprint_bytes
            .map(|b| format!("{:.2} MB ({} B)", b as f64 / (1024.0 * 1024.0), b))
            .unwrap_or_else(|| "n/a".into());
        let leak_s = lv
            .jit_live_allocs_delta
            .map(|d| {
                if d == 0 {
                    "0 leaks ✓".into()
                } else {
                    format!("{d:+} live allocs")
                }
            })
            .unwrap_or_else(|| "n/a".into());
        out.push_str(&format!(
            "  Live Native Run      : RSS={} | Peak Footprint={} | Binary={:.1} KB | Time={:.2} ms | Heap={} (freed={})\n",
            rss_s,
            fp_s,
            lv.binary_bytes as f64 / 1024.0,
            lv.exec_us as f64 / 1000.0,
            leak_s,
            lv.jit_freed_allocs_delta.unwrap_or(0)
        ));
    }
    for f in &r.functions {
        out.push_str(&format!(
            "  fn {:<24} fn_arena={} loop_arenas={} drops={} allocs=[{}]\n",
            f.fn_name,
            f.fn_arena_promoted,
            f.loop_arenas_promoted,
            f.auto_drops,
            f.alloc_sites.join(", ")
        ));
    }
    if !r.hints.is_empty() {
        out.push_str("  Insights & Hints:\n");
        for h in &r.hints {
            out.push_str(&format!("    - {h}\n"));
        }
    }
    out
}

pub fn render_mem_profile_json(r: &MemProfileReport) -> String {
    let fns_json: Vec<String> = r
        .functions
        .iter()
        .map(|f| {
            let allocs: Vec<String> = f.alloc_sites.iter().map(|s| esc(s)).collect();
            let hints: Vec<String> = f.hints.iter().map(|s| esc(s)).collect();
            format!(
                "{{\"fn_name\":{},\"fn_arena_promoted\":{},\"loop_arenas_promoted\":{},\"auto_drops\":{},\"alloc_sites\":[{}],\"hints\":[{}]}}",
                esc(&f.fn_name),
                f.fn_arena_promoted,
                f.loop_arenas_promoted,
                f.auto_drops,
                allocs.join(","),
                hints.join(",")
            )
        })
        .collect();
    let hints_json: Vec<String> = r.hints.iter().map(|h| esc(h)).collect();
    let live_json = match &r.live {
        Some(lv) => format!(
            "{{\"binary_bytes\":{},\"max_rss_bytes\":{},\"peak_footprint_bytes\":{},\"exec_us\":{},\"exit_ok\":{},\"jit_live_allocs_delta\":{},\"jit_freed_allocs_delta\":{}}}",
            lv.binary_bytes,
            lv.max_rss_bytes
                .map(|v| v.to_string())
                .unwrap_or_else(|| "null".into()),
            lv.peak_footprint_bytes
                .map(|v| v.to_string())
                .unwrap_or_else(|| "null".into()),
            lv.exec_us,
            lv.exit_ok,
            lv.jit_live_allocs_delta
                .map(|v| v.to_string())
                .unwrap_or_else(|| "null".into()),
            lv.jit_freed_allocs_delta
                .map(|v| v.to_string())
                .unwrap_or_else(|| "null".into())
        ),
        None => "null".into(),
    };
    format!(
        "{{\"module\":{},\"soa_vecs_lowered\":{},\"soa_dead_cols_eliminated\":{},\"auto_arenas_promoted\":{},\"auto_drops_inserted\":{},\"ownership_moves_tracked\":{},\"metal_linked\":{},\"functions\":[{}],\"hints\":[{}],\"live\":{}}}",
        esc(&r.module_name),
        r.soa_vecs_lowered,
        r.soa_dead_cols_eliminated,
        r.auto_arenas_promoted,
        r.auto_drops_inserted,
        r.ownership_moves_tracked,
        r.metal_linked,
        fns_json.join(","),
        hints_json.join(","),
        live_json
    )
}
