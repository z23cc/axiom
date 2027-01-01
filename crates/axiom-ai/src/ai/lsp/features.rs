//! LSP diagnostics, CodeLens, hover, code actions, formatting, inlay hints, and workspace symbols.

use super::LspState;
use super::names::{Meaning, name_at, owner, uses};
use super::navigation::{collect_workspace_docs, doc_reference, in_doc_comment};
use super::position::LineIndex;
use crate::acp;
use crate::ast::{Block, FnDef, Item, Module, Span, Stmt};
use crate::autofix::auto_fix_source;
use crate::doc::Symbol;
use crate::fmt;
use crate::frontend::workspace::{LoadError, LoadedWorkspace, import_span};
use crate::json::esc;
use crate::oracle::explain_module_perf;
use crate::parser::parse_module;
use crate::smt::VerifyStatus;
use crate::synth::synth_from_spec;
use crate::verify::builtins;
use std::collections::BTreeMap;
use std::path::Path;

/// What `axiom check` says about the document with the text `src` at `path`. A problem of a file it
/// imports is at the import.
pub(super) fn build_diagnostics(
    proof_db: &mut crate::incremental::IncrementalDb,
    path: &Path,
    src: &str,
    loaded: &Result<LoadedWorkspace, LoadError>,
) -> Vec<String> {
    const ERROR: u8 = 1;
    const WARNING: u8 = 2;
    let index = LineIndex::new(src);
    let mut out = Vec::new();
    let mut push = |files: &[&Path],
                    (line, col): (usize, usize),
                    severity,
                    source: &str,
                    code: Option<&str>,
                    message: &str| {
        let (range, message) = if files.iter().any(|file| *file != path) {
            let files: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
            (
                index.line_range(import_span(src, 0).line),
                format!("{}:{line}:{col}: {message}", files.join(" or ")),
            )
        } else if col == 0 {
            (index.line_range(line), message.to_owned())
        } else {
            (index.diagnostic_range(line, col), message.to_owned())
        };
        let code = match code {
            Some(code) => format!("\"code\":{},", esc(code)),
            None => String::new(),
        };
        out.push(format!(
            "{{\"range\":{range},\"severity\":{severity},\"source\":\"{source}\",{code}\"message\":{}}}",
            esc(&message)
        ));
    };
    let ws = match loaded {
        Ok(ws) => ws,
        Err(e) => {
            let place = (e.span.line, e.span.col);
            let file = e.file.as_deref();
            push(
                file.as_slice(),
                place,
                ERROR,
                "axiom-parser",
                None,
                &e.message,
            );
            return out;
        }
    };
    let rep = acp::analyze_module_incremental(proof_db, &ws.merged).0;
    let origins = ws.origins();
    for d in &rep.tier0.diagnostics {
        let severity = if d.severity == "ERROR" {
            ERROR
        } else {
            WARNING
        };
        let message = format!("[{}] {}", d.code, d.message);
        let files = origins.files(&d.symbol, d.line, d.col);
        let place = (d.line, d.col);
        push(
            &files,
            place,
            severity,
            "axiom-tier0",
            Some(&d.code),
            &message,
        );
    }
    for v in rep.tier1.iter().filter(|v| v.status.blocks_codegen()) {
        let (file, line) = origins.place(&v.fn_name).unzip();
        let failed = v.status == VerifyStatus::ProofFailed;
        let values = v.counterexample.iter().flat_map(|c| &c.values);
        let values: Vec<String> = values.map(|(k, val)| format!("{k}={val}")).collect();
        let message = format!(
            "Z3 {} for `{}`: {}{}",
            if failed {
                "ProofFailed"
            } else {
                "found no proof"
            },
            v.fn_name,
            v.note.as_deref().unwrap_or("proof obligation violated"),
            if values.is_empty() {
                String::new()
            } else {
                format!(" [counterexample: {}]", values.join(", "))
            }
        );
        let severity = if failed { ERROR } else { WARNING };
        let place = (line.unwrap_or(1), 0);
        push(file.as_slice(), place, severity, "axiom-z3", None, &message);
    }
    out
}

pub(super) fn build_code_lenses(state: &LspState, uri: &str) -> Vec<String> {
    let mut lenses = Vec::new();
    let Some(Ok(ws)) = state.load(uri) else {
        return lenses;
    };
    let rep = acp::analyze_module(&ws.merged);
    let perf = explain_module_perf(&ws.merged);
    let perf_map: BTreeMap<String, Vec<String>> = perf
        .functions
        .into_iter()
        .map(|f| (f.fn_name, f.optimizations_fired))
        .collect();
    let origins = ws.origins();
    for v in &rep.tier1 {
        let l = match origins.place(&v.fn_name) {
            Some((file, line)) if file == ws.entry().0 => line.saturating_sub(1),
            _ => continue,
        };
        let hash = rep
            .csg
            .nodes
            .get(&v.fn_name)
            .map(|n| n.short_hash())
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
        return vec![(
            "axiom holes FILE --live".into(),
            "Run bounded tests to inspect the first reached hole per run. External and method calls are unsupported.",
        )];
    }
    let mut tips = vec![
        (
            "axiom captures FILE".into(),
            "Inspect conservative effects, callbacks and parameter escapes. Empty results do not prove purity.",
        ),
        (
            "axiom check FILE --strength".into(),
            "Check scalar postconditions for vacuity and surviving mutations. Bounded warnings do not change proof status.",
        ),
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

fn hover_symbol(ws: &LoadedWorkspace, offset: usize) -> Option<Symbol> {
    let (_, src, entry) = ws.entry();
    let name = name_at(src, offset)?;
    let here = uses(src, name, Some((ws, &ws.entry_module)))
        .ok()?
        .into_iter()
        .find(|u| u.start <= offset && offset <= u.end)?;
    let mut declaration = None;
    let module = if here.meaning == Some(Meaning::Other("a method")) {
        // The name walker also marks calls as methods. Only a declaration has
        // an unambiguous identity without resolving the receiver's type.
        let index = LineIndex::new(src);
        let matches = |span: Span| index.name(span, name) == Some((here.start, here.end));
        declaration = Some(entry.items.iter().find_map(|item| {
            match item {
                Item::Impl(i) => i
                    .methods
                    .iter()
                    .find(|m| m.name == name && matches(m.span))
                    .map(|m| m.span),
                Item::Trait(t) => t
                    .methods
                    .iter()
                    .find(|m| m.name == name && matches(m.span))
                    .map(|m| m.span),
                _ => None,
            }
        })?);
        ws.entry_module.as_str()
    } else {
        owner(&ws.names(), &ws.entry_module, name, &here.meaning)?
    };
    let mut symbols = crate::doc::collect::workspace(ws, Some(module), module != ws.entry_module)
        .ok()?
        .into_iter()
        .filter(|s| {
            s.name == name
                && match declaration {
                    Some(span) => {
                        s.kind == "method"
                            && s.source.line == span.line
                            && s.source.column == span.col
                    }
                    None => s.parent.is_none() && s.kind != "impl",
                }
        });
    let symbol = symbols.next()?;
    symbols.next().is_none().then_some(symbol)
}

pub(super) fn build_hover_markdown(
    state: &LspState,
    uri: &str,
    target_line_1based: usize,
    offset: usize,
) -> Option<String> {
    let ws = state.load(uri)?.ok()?;
    let m = &ws.entry().2;
    let comment = in_doc_comment(&ws.entry().1, offset);
    let symbol = if comment {
        Some(doc_reference(&ws, &ws.entry().1, offset)?)
    } else {
        hover_symbol(&ws, offset)
    };
    let mut markdown = String::new();
    if let Some(s) = &symbol {
        markdown = format!("**`{}`**\n\n```axiom\n{}\n```", s.path, s.signature);
        if !s.docs.is_empty() {
            markdown.push_str("\n\n");
            markdown.push_str(&s.docs);
        }
        // Analysis below is keyed by the entry module's unqualified names.
        if comment || s.module != ws.entry_module || !matches!(s.kind.as_str(), "fn" | "type") {
            return Some(markdown);
        }
    }
    for item in &m.items {
        if let Item::TypeAlias(td) = item
            && symbol
                .as_ref()
                .map_or(td.span.line == target_line_1based, |s| {
                    s.kind == "type" && s.name == td.name
                })
        {
            if symbol.is_none() {
                markdown = format!("```axiom\n{}\n```", fmt::format_item(item));
            }
            return Some(format!(
                "{markdown}\n\n**Z3 Refinement Type**: `{}` refines `{}` with compile-time invariant `{}`",
                td.name,
                td.base_ty.display(),
                fmt::format_expr(&td.predicate)
            ));
        }
    }
    let f = if let Some(s) = &symbol {
        m.items.iter().find_map(|item| match item {
            Item::Fn(f) if f.name == s.name => Some(f),
            _ => None,
        })?
    } else {
        let f = function_at(m, target_line_1based)?;
        markdown = format!("```axiom\n{}\n```", fmt::format_fn_signature(f));
        f
    };
    let rep = acp::analyze_module(&ws.merged);
    let perf = explain_module_perf(&ws.merged);
    let hash = rep
        .csg
        .nodes
        .get(&f.name)
        .map(|n| n.short_hash())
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
    if let Some(pi) = perf.functions.iter().find(|x| x.fn_name == f.name)
        && !pi.optimizations_fired.is_empty()
    {
        extra.push_str(&format!(
            "  \n**Performance Oracle**: ⚡ {}",
            pi.optimizations_fired.join(" · ")
        ));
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
        "{markdown}\n\n**CSG Hash**: `{}#{}`  \n**Z3 Verification**: {}{}",
        f.name, hash, z3, extra
    ))
}

pub(super) fn build_code_actions(uri: &str, src: &str, line: usize) -> Vec<String> {
    let mut actions = Vec::new();
    let Ok(m) = parse_module(src) else {
        return actions;
    };
    // The tools that rewrite see one file. What it imports would be unknown to them.
    let mut rewrites = Vec::new();
    if m.imports.is_empty() {
        if src.contains('?')
            && let Ok(rep) = synth_from_spec(src)
        {
            let title = format!(
                "✨ Synthesize ?synth via Z3 ({} fn(s))",
                rep.synthesized_fns.len()
            );
            let any = !rep.synthesized_fns.is_empty();
            rewrites.push((any, title, "quickfix", rep.synthesized_source));
        }
        if let Ok(rep) = crate::infer_specs::infer_specs_source(src) {
            let title = format!(
                "✨ Infer Z3-proven specs ({} clause(s), {} -> {} proven)",
                rep.inferred.len(),
                rep.proven_before,
                rep.proven_after
            );
            let any = !rep.inferred.is_empty();
            rewrites.push((any, title, "refactor.rewrite", rep.annotated_source));
        }
        if let Ok(rep) = auto_fix_source(src) {
            let title = format!("Axiom Auto-Fix ({} repair(s))", rep.applied_fixes.len());
            let any = !rep.applied_fixes.is_empty();
            rewrites.push((any, title, "quickfix", rep.fixed_source));
        }
    }
    let whole = LineIndex::new(src).whole();
    for (any, title, kind, text) in rewrites {
        if any && text != src {
            actions.push(format!(
                "{{\"title\":{},\"kind\":\"{kind}\",\"edit\":{{\"changes\":{{{}:[{{\"range\":{whole},\"newText\":{}}}]}}}}}}",
                esc(&title),
                esc(uri),
                esc(&text)
            ));
        }
    }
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
    actions
}

pub(super) fn build_formatting_edits(src: &str) -> Vec<String> {
    let Ok(formatted) = fmt::format_source(src) else {
        return Vec::new();
    };
    if formatted == src {
        return Vec::new();
    }
    vec![format!(
        "{{\"range\":{},\"newText\":{}}}",
        LineIndex::new(src).whole(),
        esc(&formatted)
    )]
}

pub(super) fn builtin_owner<'a>(
    m: Option<&Module>,
    receiver: &'a str,
    instance: bool,
) -> (&'a str, bool) {
    let base = receiver.split('<').next().unwrap_or(receiver);
    if m.is_some_and(|m| {
        m.items
            .iter()
            .any(|it| matches!(it, Item::Table(t) if t.name == base))
    }) {
        (builtins::TABLE, false)
    } else {
        (receiver, !instance && builtins::is_module(receiver))
    }
}

pub(super) fn param_types(f: &FnDef) -> BTreeMap<String, String> {
    f.params
        .iter()
        .map(|p| (p.name.clone(), p.ty.display()))
        .collect()
}

pub(super) fn bind_local_type(
    m: &Module,
    types: &mut BTreeMap<String, String>,
    name: &str,
    ty: Option<&crate::ast::TypeExpr>,
    value: &crate::ast::Expr,
) -> Option<String> {
    let inferred = ty
        .map(|t| t.display())
        .or_else(|| infer_inlay_expr_ty(m, value, types));
    if let Some(t) = &inferred {
        types.insert(name.to_owned(), t.clone());
    } else {
        types.remove(name);
    }
    inferred
}

fn infer_inlay_expr_ty(
    m: &Module,
    e: &crate::ast::Expr,
    types: &BTreeMap<String, String>,
) -> Option<String> {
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
        } => {
            let method = crate::ast::source_method(method);
            let ty = types.get(receiver);
            let resolved = ty.unwrap_or(receiver);
            let (owner, module) = builtin_owner(Some(m), resolved, ty.is_some());
            if let Some(op) = builtins::lookup(owner, method, module) {
                return Some(op.source_result(resolved).display());
            }
            m.items
                .iter()
                .find_map(|it| match it {
                    Item::Impl(im) if im.target_ty == *resolved => im
                        .methods
                        .iter()
                        .find(|mf| mf.name == method)
                        .map(|mf| mf.ret_ty.display()),
                    _ => None,
                })
                .or_else(|| {
                    crate::stdlib::public_methods(resolved)
                        .find(|f| f.name == method)
                        .map(|f| f.ret_ty.display())
                })
        }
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
    index: &LineIndex<'_>,
    blk: &Block,
    mut types: BTreeMap<String, String>,
    start_line1: usize,
    end_line1: usize,
    out: &mut Vec<String>,
) {
    for st in &blk.stmts {
        match st {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                if let Some(inferred) = bind_local_type(m, &mut types, name, ty.as_ref(), value)
                    && ty.is_none()
                    && span.line >= start_line1
                    && span.line <= end_line1
                    && let Some((_, end)) = index.name(*span, name)
                {
                    out.push(format!(
                                "{{\"position\":{},\"label\":{},\"kind\":1,\"paddingLeft\":false,\"paddingRight\":true}}",
                                index.position_json(end),
                                esc(&format!(": {inferred}"))
                            ));
                }
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                for blk in std::iter::once(then_blk).chain(else_blk) {
                    let types = types.clone();
                    collect_inlay_hints_block(m, index, blk, types, start_line1, end_line1, out);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. } => {
                let types = types.clone();
                collect_inlay_hints_block(m, index, body, types, start_line1, end_line1, out);
            }
            _ => {}
        }
    }
}

pub(super) fn build_inlay_hints(
    state: &LspState,
    uri: &str,
    start_line0: usize,
    end_line0: usize,
) -> Vec<String> {
    let Some(Ok(ws)) = state.load(uri) else {
        return Vec::new();
    };
    let (_, src, m) = ws.entry();
    let index = LineIndex::new(src);
    let lo = start_line0.saturating_add(1);
    let hi = end_line0.saturating_add(1);
    let mut hints = Vec::new();

    // AI-Native 6.0 inline verification & memory optimization badges on fn declarations
    let rep = acp::analyze_module(&ws.merged);
    let z3_map: BTreeMap<&str, &VerifyStatus> = rep
        .tier1
        .iter()
        .map(|v| (v.fn_name.as_str(), &v.status))
        .collect();
    let mem_rep = crate::mem_profile::profile_memory_module(&ws.merged, false).ok();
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
                        hints.push(format!(
                            "{{\"position\":{},\"label\":{},\"kind\":1,\"paddingLeft\":true,\"paddingRight\":false}}",
                            index.position_json(index.line_end(f.span.line - 1)),
                            esc(&format!("/* {} */", badges.join(" · ")))
                        ));
                    }
                }
                let types = param_types(f);
                collect_inlay_hints_block(&ws.merged, &index, &f.body, types, lo, hi, &mut hints);
            }
            Item::Impl(im) => {
                for mf in &im.methods {
                    let types = param_types(mf);
                    let body = &mf.body;
                    collect_inlay_hints_block(&ws.merged, &index, body, types, lo, hi, &mut hints);
                }
            }
            _ => {}
        }
    }

    // Unison-inspired inline pure watch probes (`//> <expr>` -> `=> <value>` inlay hint).
    for (line, expr) in crate::ai::eval_probe::extract_watch_probes(src) {
        if line >= lo && line <= hi {
            let label = match crate::ai::eval_probe::eval_pure_expr(&ws.merged, &expr, None, None) {
                Ok(res) => format!(" => {} : {}", res.value, res.ty),
                Err(err) => format!(" => [watch error: {err}]"),
            };
            hints.push(format!(
                "{{\"position\":{},\"label\":{},\"kind\":1,\"paddingLeft\":true,\"paddingRight\":false}}",
                index.position_json(index.line_end(line - 1)),
                esc(&label)
            ));
        }
    }
    hints
}

pub(crate) fn build_workspace_symbols(state: &LspState, query: &str) -> Vec<String> {
    let q = query.to_ascii_lowercase();
    let mut docs = state.docs.clone();
    for uri in state.docs.keys() {
        docs.extend(collect_workspace_docs(state, uri));
    }

    let mut out = Vec::new();
    for (uri, src) in docs {
        let Ok(m) = parse_module(&src) else {
            continue;
        };
        let index = LineIndex::new(&src);
        let mut push_sym = |name: &str, kind: u8, span: Span, container: Option<&str>| {
            if !q.is_empty() && !name.to_ascii_lowercase().contains(&q) {
                return;
            }
            let loc = format!(
                "{{\"uri\":{},\"range\":{}}}",
                esc(&uri),
                index.name_range(span, name)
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
