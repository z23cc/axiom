//! LSP diagnostics, CodeLens, hover, code actions, formatting, inlay hints, and workspace symbols.

use super::navigation::{collect_workspace_docs, format_lsp_range};
use super::LspState;
use crate::acp;
use crate::ast::{Block, FnDef, Item, Module, Span, Stmt};
use crate::autofix::auto_fix_source;
use crate::fmt;
use crate::json::esc;
use crate::oracle::explain_module_perf;
use crate::parser::parse_module;
use crate::smt::VerifyStatus;
use crate::synth::synth_from_spec;
use std::collections::BTreeMap;

pub(super) fn build_publish_diagnostics(
    proof_db: &mut crate::incremental::IncrementalDb,
    uri: &str,
    src: &str,
) -> String {
    let mut diags: Vec<String> = Vec::new();
    let parsed = parse_module(src).map_err(|e| {
        format!(
            "parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    });
    let analyzed = parsed.map(|m| acp::analyze_module_incremental(proof_db, &m).0);
    match analyzed {
        Err(e) => {
            diags.push(format!(
                "{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":0,\"character\":1}}}},\"severity\":1,\"source\":\"axiom-parser\",\"message\":{}}}",
                esc(&e)
            ));
        }
        Ok(rep) => {
            for d in &rep.tier0.diagnostics {
                let l = d.line.saturating_sub(1);
                let c = d.col.saturating_sub(1);
                let msg = format!("[{}] {}", d.code, d.message);
                diags.push(format!(
                    "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"severity\":1,\"source\":\"axiom-tier0\",\"code\":{},\"message\":{}}}",
                    l, c, l, c + 1, esc(&d.code), esc(&msg)
                ));
            }
            let fn_lines = collect_fn_lines(src);
            for v in &rep.tier1 {
                if v.status == VerifyStatus::ProofFailed {
                    let l = fn_lines
                        .get(&v.fn_name)
                        .copied()
                        .unwrap_or(1)
                        .saturating_sub(1);
                    let ce = v
                        .counterexample
                        .as_ref()
                        .map(|c| {
                            let assigns: Vec<String> = c
                                .values
                                .iter()
                                .map(|(k, val)| format!("{}={}", k, val))
                                .collect();
                            format!(" [counterexample: {}]", assigns.join(", "))
                        })
                        .unwrap_or_default();
                    let note = v.note.as_deref().unwrap_or("proof obligation violated");
                    let msg = format!("Z3 ProofFailed for `{}`: {}{}", v.fn_name, note, ce);
                    diags.push(format!(
                        "{{\"range\":{{\"start\":{{\"line\":{},\"character\":0}},\"end\":{{\"line\":{},\"character\":80}}}},\"severity\":1,\"source\":\"axiom-z3\",\"message\":{}}}",
                        l, l, esc(&msg)
                    ));
                }
            }
        }
    }
    format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{{\"uri\":{},\"diagnostics\":[{}]}}}}",
        esc(uri),
        diags.join(",")
    )
}

pub(super) fn build_code_lenses(src: &str) -> Vec<String> {
    let mut lenses = Vec::new();
    let Ok(m) = parse_module(src) else {
        return lenses;
    };
    let rep = acp::analyze_module(&m);
    let perf = explain_module_perf(&m);
    let perf_map: BTreeMap<String, Vec<String>> = perf
        .functions
        .into_iter()
        .map(|f| (f.fn_name, f.optimizations_fired))
        .collect();
    let fn_lines = collect_fn_lines(src);
    for v in &rep.tier1 {
        let l = fn_lines
            .get(&v.fn_name)
            .copied()
            .unwrap_or(1)
            .saturating_sub(1);
        let hash = rep
            .csg
            .nodes
            .get(&v.fn_name)
            .map(|n| n.hash.as_str())
            .unwrap_or("0000");
        let perf_suffix = perf_map
            .get(&v.fn_name)
            .filter(|hits| !hits.is_empty())
            .map(|hits| format!(" | ⚡ {}", hits.join(", ")))
            .unwrap_or_default();
        let title = match v.status {
            VerifyStatus::Proven => format!(
                "✓ Z3 Proven ({}/{} obligations) | CSG #{}{}",
                v.obligations_proven, v.obligations_checked, hash, perf_suffix
            ),
            VerifyStatus::ProofFailed => format!(
                "✗ Z3 ProofFailed ({}) — Quick Fix available{}",
                v.note.as_deref().unwrap_or("counterexample"),
                perf_suffix
            ),
            VerifyStatus::FallbackSim => {
                format!("~ Tier-2 Sim Fallback | CSG #{}{}", hash, perf_suffix)
            }
            VerifyStatus::Unchecked => format!("○ Unchecked | CSG #{}{}", hash, perf_suffix),
        };
        lenses.push(format!(
            "{{\"range\":{{\"start\":{{\"line\":{},\"character\":0}},\"end\":{{\"line\":{},\"character\":1}}}},\"command\":{{\"title\":{},\"command\":\"axiom.inspect\",\"arguments\":[{}]}}}}",
            l, l, esc(&title), esc(&v.fn_name)
        ));
        if matches!(
            v.status,
            VerifyStatus::Unchecked | VerifyStatus::ProofFailed
        ) {
            lenses.push(format!(
                "{{\"range\":{{\"start\":{{\"line\":{},\"character\":0}},\"end\":{{\"line\":{},\"character\":1}}}},\"command\":{{\"title\":\"✨ Infer Z3 specs\",\"command\":\"axiom.inferSpecs\",\"arguments\":[{}]}}}}",
                l, l, esc(&v.fn_name)
            ));
        }
    }
    lenses
}

fn function_at(m: &Module, line: usize) -> Option<&FnDef> {
    let f = m
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) if f.span.line <= line => Some(f),
            _ => None,
        })
        .next_back()?;
    (line < super::intellisense::next_item_line(m, f.span.line)).then_some(f)
}

fn guidance(f: &FnDef, report: &crate::check::CheckResult) -> Vec<(String, &'static str)> {
    if report.holes.iter().any(|h| h.fn_name == f.name) {
        return vec![("axiom holes FILE --live".into(), "Run bounded tests to inspect the first reached hole per run. External and method calls are unsupported.")];
    }
    let mut tips = vec![
        ("axiom captures FILE".into(), "Inspect conservative effects, callbacks and parameter escapes. Empty results do not prove purity."),
        ("axiom check FILE --strength".into(), "Check scalar postconditions for vacuity and surviving mutations. Bounded warnings do not change proof status."),
    ];
    let prove = format!("axiom prove FILE --fn {}", f.name);
    let ni = format!("{prove} --noninterference");
    let secret = f.params.iter().any(|p| p.ty.is_secret());
    let target = if secret && f.ensures.is_empty() && f.requires.is_empty() {
        &ni
    } else {
        &prove
    };
    tips.push((format!("{target} --alethe NEW_DIR"), "CLI only. Export evidence with cvc5 and Carcara for a pure loop-free scalar target without calls. Ordinary proof needs ensures."));
    let reason = if !secret {
        "Requires a Secret parameter. Checks public return independence, excluding timing."
    } else if !f.requires.is_empty() {
        "Unsupported with requires. Public return independence needs unrestricted inputs."
    } else {
        "Compare public returns with independent Secret inputs. Pure loop-free scalar functions without calls only. Timing is excluded."
    };
    tips.push((ni, reason));
    tips
}

pub(super) fn build_hover_markdown(src: &str, target_line_1based: usize) -> Option<String> {
    let m = parse_module(src).ok()?;
    // First check if hovering directly on a Z3 Refinement Type declaration!
    for item in &m.items {
        if let Item::TypeAlias(td) = item {
            if td.span.line == target_line_1based {
                return Some(format!(
                    "```axiom\n{}\n```\n\n**Z3 Refinement Type**: `{}` refines `{}` with compile-time invariant `{}`",
                    fmt::format_item(item),
                    td.name,
                    td.base_ty.display(),
                    fmt::format_expr(&td.predicate)
                ));
            }
        }
    }
    let rep = acp::analyze_module(&m);
    let perf = explain_module_perf(&m);
    let f = function_at(&m, target_line_1based)?;
    let sig = fmt::format_fn_signature(f);
    let hash = rep
        .csg
        .nodes
        .get(&f.name)
        .map(|n| n.hash.as_str())
        .unwrap_or("0000");
    let z3 = rep
        .tier1
        .iter()
        .find(|v| v.fn_name == f.name)
        .map(|v| {
            format!(
                "`{}` ({})",
                v.status.badge(),
                v.note.as_deref().unwrap_or("")
            )
        })
        .unwrap_or_else(|| "`Unchecked`".into());
    let mut extra = String::new();
    if let Some(pi) = perf.functions.iter().find(|x| x.fn_name == f.name) {
        if !pi.optimizations_fired.is_empty() {
            extra.push_str(&format!(
                "  \n**Performance Oracle**: ⚡ {}",
                pi.optimizations_fired.join(" · ")
            ));
        }
    }
    for item in &m.items {
        if let Item::TypeAlias(td) = item {
            let referenced =
                f.params.iter().any(|p| p.ty.display() == td.name) || f.ret_ty.display() == td.name;
            if referenced {
                extra.push_str(&format!(
                    "  \n**Refinement Type `{}`**: `{} where {}`",
                    td.name,
                    td.base_ty.display(),
                    fmt::format_expr(&td.predicate)
                ));
            }
        }
    }
    for (command, reason) in guidance(f, &rep.tier0) {
        extra.push_str(&format!("\n\n`{command}` — {reason}"));
    }
    Some(format!(
        "```axiom\n{}\n```\n\n**CSG Hash**: `{}#{}`  \n**Z3 Verification**: {}{}",
        sig, f.name, hash, z3, extra
    ))
}

pub(super) fn build_code_actions(uri: &str, src: &str, line: usize) -> Vec<String> {
    let mut actions = Vec::new();
    let line_count = src.lines().count() + 1;
    if src.contains('?') {
        if let Ok(srep) = synth_from_spec(src) {
            if !srep.synthesized_fns.is_empty() && srep.synthesized_source != src {
                let title = format!(
                    "✨ Synthesize ?synth via Z3 ({} fn(s))",
                    srep.synthesized_fns.len()
                );
                actions.push(format!(
                    "{{\"title\":{},\"kind\":\"quickfix\",\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{},\"character\":0}}}},\"newText\":{}}}]}}}}}}",
                    esc(&title),
                    esc(uri),
                    line_count,
                    esc(&srep.synthesized_source)
                ));
            }
        }
    }
    if let Ok(irep) = crate::infer_specs::infer_specs_source(src) {
        if !irep.inferred.is_empty() && irep.annotated_source != src {
            let title = format!(
                "✨ Infer Z3-proven specs ({} clause(s), {} -> {} proven)",
                irep.inferred.len(),
                irep.proven_before,
                irep.proven_after
            );
            actions.push(format!(
                "{{\"title\":{},\"kind\":\"refactor.rewrite\",\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{},\"character\":0}}}},\"newText\":{}}}]}}}}}}",
                esc(&title),
                esc(uri),
                line_count,
                esc(&irep.annotated_source)
            ));
        }
    }
    if let Ok(rep) = auto_fix_source(src) {
        if !rep.applied_fixes.is_empty() && rep.fixed_source != src {
            let title = format!("Axiom Auto-Fix ({} repair(s))", rep.applied_fixes.len());
            actions.push(format!(
                "{{\"title\":{},\"kind\":\"quickfix\",\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{},\"character\":0}}}},\"newText\":{}}}]}}}}}}",
                esc(&title),
                esc(uri),
                line_count,
                esc(&rep.fixed_source)
            ));
        }
    }
    if let Ok(m) = parse_module(src) {
        if let Some(f) = function_at(&m, line) {
            for (title, reason) in guidance(f, &crate::check::check_module(&m)) {
                actions.push(
                    serde_json::json!({
                        "title":title, "kind":"source.axiom.guidance",
                        "disabled":{"reason":format!("Run manually. {reason}")}
                    })
                    .to_string(),
                );
            }
        }
    }
    actions
}

pub(super) fn build_formatting_edits(src: &str) -> Vec<String> {
    let Ok(m) = parse_module(src) else {
        return Vec::new();
    };
    let formatted = fmt::format_module(&m);
    if formatted == src {
        return Vec::new();
    }
    let line_count = src.lines().count() + 1;
    vec![format!(
        "{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{},\"character\":0}}}},\"newText\":{}}}",
        line_count,
        esc(&formatted)
    )]
}

pub(super) fn infer_inlay_expr_ty(m: &Module, e: &crate::ast::Expr) -> Option<String> {
    use crate::ast::Expr;
    match e {
        Expr::IntLit(_, _) => Some("u64".into()),
        Expr::FloatLit(_, _) => Some("f64".into()),
        Expr::BoolLit(_, _) => Some("bool".into()),
        Expr::StrLit(_, _) => Some("str".into()),
        Expr::StructLit { name, .. } => Some(name.clone()),
        Expr::VariantLit { typestate, .. } => Some(typestate.clone()),
        Expr::Call { callee, .. } => m.items.iter().find_map(|it| match it {
            Item::Fn(f) if f.name == *callee => Some(f.ret_ty.display()),
            Item::ExternFn(ef) if ef.name == *callee => Some(ef.ret_ty.display()),
            _ => None,
        }),
        Expr::MethodCall {
            receiver, method, ..
        } => match (receiver.as_str(), method.as_str()) {
            ("Vec", "new" | "with_capacity") => Some("Vec".into()),
            ("Vec", "new_f64" | "with_capacity_f64") => Some("Vec<f64>".into()),
            ("Vec", "new_str" | "with_capacity_str") => Some("Vec<str>".into()),
            ("Vec", "new_u8" | "with_capacity_u8") => Some("Vec<u8>".into()),
            ("Vec", "new_f32" | "with_capacity_f32") => Some("Vec<f32>".into()),
            ("Map", "new" | "with_capacity") => Some("Map".into()),
            ("Map", "new_str" | "with_capacity_str") | ("StrMap", "new" | "with_capacity") => {
                Some("StrMap".into())
            }
            ("StrBuf", "new" | "with_capacity") => Some("StrBuf".into()),
            ("Bytes", "new" | "from_str") => Some("Bytes".into()),
            ("Tokenizer", "new") => Some("Tokenizer".into()),
            ("KvStore", "new") => Some("KvStore".into()),
            ("KvCache", "new") => Some("KvCache".into()),
            ("HttpRouter", "new") => Some("HttpRouter".into()),
            ("Json", "parse") => Some("JsonDoc".into()),
            ("Clock", "now" | "elapsed_us")
            | ("Time", "now_ms" | "now_ns")
            | ("Rand", "next_u64") => Some("u64".into()),
            ("Fs", "read_text") | ("Io", "read_file") => Some("Tainted<str>".into()),
            ("Fs", "write_text") => Some("bool".into()),
            ("Io", "env" | "arg") => Some("str".into()),
            ("Io", "argc") => Some("u64".into()),
            (_, "slice") => Some("Vec".into()),
            (_, "any" | "all" | "contains" | "has") => Some("bool".into()),
            (_, "find") => Some("i64".into()),
            (_, "get_or" | "len") => Some("u64".into()),
            _ => m.items.iter().find_map(|it| match it {
                Item::Impl(im) if im.target_ty == *receiver => im
                    .methods
                    .iter()
                    .find(|mf| mf.name == *method)
                    .map(|mf| mf.ret_ty.display()),
                _ => None,
            }),
        },
        Expr::Binary {
            op:
                crate::ast::BinOp::Eq
                | crate::ast::BinOp::Ne
                | crate::ast::BinOp::Lt
                | crate::ast::BinOp::Le
                | crate::ast::BinOp::Gt
                | crate::ast::BinOp::Ge
                | crate::ast::BinOp::And
                | crate::ast::BinOp::Or,
            ..
        } => Some("bool".into()),
        Expr::Closure { params, .. } => Some(format!("fn({})", vec!["_"; params.len()].join(", "))),
        _ => None,
    }
}

pub(super) fn collect_inlay_hints_block(
    m: &Module,
    src_lines: &[&str],
    blk: &Block,
    start_line1: usize,
    end_line1: usize,
    out: &mut Vec<String>,
) {
    for st in &blk.stmts {
        match st {
            Stmt::Let {
                name,
                ty: None,
                value,
                span,
                ..
            } => {
                if span.line >= start_line1 && span.line <= end_line1 {
                    if let Some(inferred) = infer_inlay_expr_ty(m, value) {
                        if let Some(line_txt) = src_lines.get(span.line.saturating_sub(1)) {
                            if let Some(pos) = line_txt.find(name.as_str()) {
                                let char_after = pos + name.len();
                                out.push(format!(
                                    "{{\"position\":{{\"line\":{},\"character\":{}}},\"label\":{},\"kind\":1,\"paddingLeft\":false,\"paddingRight\":true}}",
                                    span.line.saturating_sub(1),
                                    char_after,
                                    esc(&format!(": {inferred}"))
                                ));
                            }
                        }
                    }
                }
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                collect_inlay_hints_block(m, src_lines, then_blk, start_line1, end_line1, out);
                if let Some(eb) = else_blk {
                    collect_inlay_hints_block(m, src_lines, eb, start_line1, end_line1, out);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. } => {
                collect_inlay_hints_block(m, src_lines, body, start_line1, end_line1, out);
            }
            _ => {}
        }
    }
}

pub(super) fn build_inlay_hints(src: &str, start_line0: usize, end_line0: usize) -> Vec<String> {
    let Ok(m) = parse_module(src) else {
        return Vec::new();
    };
    let lines: Vec<&str> = src.lines().collect();
    let lo = start_line0.saturating_add(1);
    let hi = end_line0.saturating_add(1);
    let mut hints = Vec::new();

    // AI-Native 6.0 inline verification & memory optimization badges on fn declarations
    let rep = acp::analyze_module(&m);
    let z3_map: BTreeMap<&str, &VerifyStatus> = rep
        .tier1
        .iter()
        .map(|v| (v.fn_name.as_str(), &v.status))
        .collect();
    let mem_rep = crate::mem_profile::profile_memory_module(&m, false).ok();
    let mem_fn_map: BTreeMap<&str, &crate::mem_profile::FnMemProfile> = mem_rep
        .as_ref()
        .map(|mr| {
            mr.functions
                .iter()
                .map(|fm| (fm.fn_name.as_str(), fm))
                .collect()
        })
        .unwrap_or_default();
    let soa_dead_cols = mem_rep
        .as_ref()
        .map(|mr| mr.soa_dead_cols_eliminated)
        .unwrap_or(0);

    for item in &m.items {
        match item {
            Item::Fn(f) => {
                if f.span.line >= lo && f.span.line <= hi {
                    let mut badges: Vec<String> = Vec::new();
                    if let Some(&status) = z3_map.get(f.name.as_str()) {
                        match status {
                            VerifyStatus::Proven => badges.push("✓ Z3 Proven".into()),
                            VerifyStatus::ProofFailed => badges.push("✗ Z3 Failed".into()),
                            _ => {}
                        }
                    }
                    if let Some(fm) = mem_fn_map.get(f.name.as_str()) {
                        if fm.fn_arena_promoted || fm.loop_arenas_promoted > 0 {
                            badges.push("⚡ Auto-Arena".into());
                        }
                        if soa_dead_cols > 0 && fm.alloc_sites.iter().any(|s| s.starts_with("Vec"))
                        {
                            badges.push(format!("⚡ Auto-SoA (-{} dead col)", soa_dead_cols));
                        }
                    }
                    if !badges.is_empty() {
                        if let Some(line_txt) = lines.get(f.span.line.saturating_sub(1)) {
                            hints.push(format!(
                                "{{\"position\":{{\"line\":{},\"character\":{}}},\"label\":{},\"kind\":1,\"paddingLeft\":true,\"paddingRight\":false}}",
                                f.span.line.saturating_sub(1),
                                line_txt.len(),
                                esc(&format!("/* {} */", badges.join(" · ")))
                            ));
                        }
                    }
                }
                collect_inlay_hints_block(&m, &lines, &f.body, lo, hi, &mut hints);
            }
            Item::Impl(im) => {
                for mf in &im.methods {
                    collect_inlay_hints_block(&m, &lines, &mf.body, lo, hi, &mut hints);
                }
            }
            _ => {}
        }
    }
    hints
}

pub(crate) fn build_workspace_symbols(state: &LspState, query: &str) -> Vec<String> {
    let q = query.to_ascii_lowercase();
    let mut docs: BTreeMap<String, String> = state.docs.clone();
    let open_uris: Vec<(String, String)> = state
        .docs
        .iter()
        .map(|(u, s)| (u.clone(), s.clone()))
        .collect();
    for (uri, src) in open_uris {
        if let Ok(m) = parse_module(&src) {
            for (other_uri, other_src) in collect_workspace_docs(state, &uri, &m) {
                docs.entry(other_uri).or_insert(other_src);
            }
        }
    }

    let mut out = Vec::new();
    for (uri, src) in docs {
        let Ok(m) = parse_module(&src) else {
            continue;
        };
        let mut push_sym = |name: &str, kind: u8, span: Span, container: Option<&str>| {
            if !q.is_empty() && !name.to_ascii_lowercase().contains(&q) {
                return;
            }
            let loc = format!(
                "{{\"uri\":{},\"range\":{}}}",
                esc(&uri),
                format_lsp_range(span.line, span.col, name.len())
            );
            let cname = container.unwrap_or(&m.name);
            out.push(format!(
                "{{\"name\":{},\"kind\":{},\"location\":{},\"containerName\":{}}}",
                esc(name),
                kind,
                loc,
                esc(cname)
            ));
        };
        for item in &m.items {
            match item {
                Item::Fn(f) => push_sym(&f.name, 12, f.span, None),
                Item::ExternFn(ef) => push_sym(&ef.name, 12, ef.span, None),
                Item::Struct(s) => push_sym(&s.name, 23, s.span, None),
                Item::Table(t) => push_sym(&t.name, 23, t.span, None),
                Item::Typestate(ts) => push_sym(&ts.name, 10, ts.span, None),
                Item::Effect(e) => push_sym(&e.name, 11, e.span, None),
                Item::Impl(im) => {
                    for mf in &im.methods {
                        push_sym(&mf.name, 6, mf.span, Some(&im.target_ty));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

pub(super) fn collect_fn_lines(src: &str) -> BTreeMap<String, usize> {
    let mut map = BTreeMap::new();
    if let Ok(m) = parse_module(src) {
        for item in &m.items {
            if let Item::Fn(f) = item {
                map.insert(f.name.clone(), f.span.line);
            }
        }
    }
    map
}
