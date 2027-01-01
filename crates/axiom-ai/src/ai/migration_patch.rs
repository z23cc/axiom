//! Unison-inspired first-class, hash-pinned semantic migration patches (`axiom.migration.v1`).
//!
//! Instead of brittle line-based text diffs, a `MigrationPatch` records semantic symbol
//! transitions (`Rename`, `AddParam`, `ReplaceBody`) pinned by α-equivalent AST hashes
//! (`fn_key::alpha_fn_digest`), replays them atomically across all files and callers in a
//! workspace, and gates commit on Tier 0 safety, Tier 1 Z3 proofs, Axiom Lock, and
//! Z3 `diff-verify` equivalence checking.

use crate::acp;
use crate::ai::lsp::virtual_rename;
use crate::ai::synth::{DiffStatus, diff_verify_parsed};
use crate::ast::{FnDef, Item, Module, TypeExpr};
use crate::frontend::fn_key::alpha_fn_digest;
use crate::lexer::{TokenKind, tokenize};
use crate::parser::{parse_block_str, parse_module};
use crate::rewrite::Edits;
use crate::sha256::to_hex;
use crate::workspace::{LoadedWorkspace, Sources, load_workspace};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const MIGRATION_PATCH_SCHEMA: &str = "axiom.migration.v1";

fn default_u64_ty() -> String {
    "u64".to_owned()
}

/// First-class, portable semantic migration patch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MigrationPatch {
    pub schema: String,
    #[serde(default)]
    pub description: String,
    pub entries: Vec<MigrationEntry>,
}

/// Single semantic symbol migration rule.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MigrationEntry {
    /// Rename a function across its declaration and every resolved reference in the workspace.
    Rename {
        from_symbol: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_hash: Option<String>,
        to_symbol: String,
    },
    /// Rename (if `to_symbol != from_symbol`) and append a trailing parameter with a default
    /// argument expression injected at every direct call site in the workspace.
    AddParam {
        from_symbol: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_hash: Option<String>,
        to_symbol: String,
        param_name: String,
        #[serde(default = "default_u64_ty")]
        param_ty: String,
        default_expr: String,
    },
    /// Replace a function's body block (pinned by `from_hash`) and verify with Axiom Lock + Z3.
    ReplaceBody {
        from_symbol: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_hash: Option<String>,
        new_body: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppliedEntry {
    pub kind: String,
    pub from_symbol: String,
    pub to_symbol: String,
    pub hash_verified: bool,
    pub files_touched: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationApplyReport {
    pub schema: String,
    pub committed: bool,
    pub applied_entries: Vec<AppliedEntry>,
    pub changed_files: BTreeMap<String, String>,
    pub diff_verify_equivalent: Vec<String>,
    pub diff_verify_divergent: Vec<String>,
    pub diff_verify_contract_weakened: Vec<String>,
    pub errors: Vec<String>,
    pub summary: String,
}

fn default_expr_for_ty(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::Bool => "false".into(),
        TypeExpr::Str => "\"\"".into(),
        TypeExpr::F64 => "0.0".into(),
        TypeExpr::Unit => "()".into(),
        _ => "0".into(),
    }
}

fn top_fns(m: &Module) -> BTreeMap<String, &FnDef> {
    let mut out = BTreeMap::new();
    for item in &m.items {
        if let Item::Fn(f) = item {
            out.insert(f.name.clone(), f);
        }
    }
    out
}

/// Automatically derives a hash-pinned `MigrationPatch` from two versions of an Axiom source file:
/// - Removed + added functions with identical α-equivalent `alpha_fn_digest` emit `Rename`
/// - Functions gaining a trailing parameter emit `AddParam`
/// - Same-signature functions with modified bodies emit `ReplaceBody`
pub fn export_migration_patch(old_src: &str, new_src: &str) -> Result<MigrationPatch, String> {
    let old_mod =
        parse_module(old_src).map_err(|e| format!("old source parse error: {}", e.message))?;
    let new_mod =
        parse_module(new_src).map_err(|e| format!("new source parse error: {}", e.message))?;
    let new_edits = Edits::of(new_src)?;

    let old_fns = top_fns(&old_mod);
    let new_fns = top_fns(&new_mod);
    let old_hashes: BTreeMap<String, String> = old_fns
        .iter()
        .map(|(k, f)| (k.clone(), to_hex(&alpha_fn_digest(f))))
        .collect();
    let new_hashes: BTreeMap<String, String> = new_fns
        .iter()
        .map(|(k, f)| (k.clone(), to_hex(&alpha_fn_digest(f))))
        .collect();

    let mut entries = Vec::new();
    let mut matched_old = BTreeSet::new();
    let mut matched_new = BTreeSet::new();

    // 1. Detect α-equivalent renames (even when params/locals were renamed too!).
    let removed: Vec<&String> = old_fns
        .keys()
        .filter(|k| !new_fns.contains_key(*k))
        .collect();
    let added: Vec<&String> = new_fns
        .keys()
        .filter(|k| !old_fns.contains_key(*k))
        .collect();
    for &old_name in &removed {
        let old_h = &old_hashes[old_name];
        let matches: Vec<&&String> = added
            .iter()
            .filter(|&&n| !matched_new.contains(n) && &new_hashes[n] == old_h)
            .collect();
        if matches.len() == 1 {
            let new_name = (*matches[0]).clone();
            matched_old.insert(old_name.clone());
            matched_new.insert(new_name.clone());
            entries.push(MigrationEntry::Rename {
                from_symbol: old_name.clone(),
                from_hash: Some(old_h.clone()),
                to_symbol: new_name,
            });
        }
    }

    // 2. Detect same-name parameter additions and body replacements.
    for (name, old_f) in &old_fns {
        let Some(new_f) = new_fns.get(name) else {
            continue;
        };
        let old_h = &old_hashes[name];
        let new_h = &new_hashes[name];
        if old_h == new_h {
            continue;
        }
        if new_f.params.len() == old_f.params.len() + 1
            && old_f
                .params
                .iter()
                .zip(&new_f.params)
                .all(|(a, b)| a.ty == b.ty && a.mode == b.mode)
            && old_f.ret_ty == new_f.ret_ty
        {
            let added_param = new_f.params.last().unwrap();
            entries.push(MigrationEntry::AddParam {
                from_symbol: name.clone(),
                from_hash: Some(old_h.clone()),
                to_symbol: name.clone(),
                param_name: added_param.name.clone(),
                param_ty: added_param.ty.display(),
                default_expr: default_expr_for_ty(&added_param.ty),
            });
        } else if old_f.params.len() == new_f.params.len()
            && old_f
                .params
                .iter()
                .zip(&new_f.params)
                .all(|(a, b)| a.ty == b.ty && a.mode == b.mode)
            && old_f.ret_ty == new_f.ret_ty
        {
            let range = new_edits.block_range(&new_f.body)?;
            entries.push(MigrationEntry::ReplaceBody {
                from_symbol: name.clone(),
                from_hash: Some(old_h.clone()),
                new_body: new_src[range].to_owned(),
            });
        }
    }

    // 3. Detect renamed + 1 added parameter when a unique unmatched removed/added pair shares prefix signature.
    for &old_name in &removed {
        if matched_old.contains(old_name) {
            continue;
        }
        let old_f = old_fns[old_name];
        let candidates: Vec<&&String> = added
            .iter()
            .filter(|&&n| {
                if matched_new.contains(n) {
                    return false;
                }
                let nf = new_fns[n];
                nf.params.len() == old_f.params.len() + 1
                    && old_f
                        .params
                        .iter()
                        .zip(&nf.params)
                        .all(|(a, b)| a.ty == b.ty && a.mode == b.mode)
                    && old_f.ret_ty == nf.ret_ty
            })
            .collect();
        if candidates.len() == 1 {
            let new_name = (*candidates[0]).clone();
            let new_f = new_fns[&new_name];
            let added_param = new_f.params.last().unwrap();
            matched_old.insert(old_name.clone());
            matched_new.insert(new_name.clone());
            entries.push(MigrationEntry::AddParam {
                from_symbol: old_name.clone(),
                from_hash: Some(old_hashes[old_name].clone()),
                to_symbol: new_name,
                param_name: added_param.name.clone(),
                param_ty: added_param.ty.display(),
                default_expr: default_expr_for_ty(&added_param.ty),
            });
        }
    }

    let description = format!(
        "Semantic migration patch from `{}` to `{}` ({} rule(s))",
        old_mod.name,
        new_mod.name,
        entries.len()
    );
    Ok(MigrationPatch {
        schema: MIGRATION_PATCH_SCHEMA.to_owned(),
        description,
        entries,
    })
}

/// Apply a `MigrationPatch` to a standalone single-file Axiom source string.
pub fn apply_migration_patch_source(
    source: &str,
    patch: &MigrationPatch,
    require_equiv: bool,
) -> Result<MigrationApplyReport, String> {
    let ws = Sources::link_text(source).map_err(String::from)?;
    apply_migration_patch_loaded(&ws, patch, require_equiv)
}

/// Apply a `MigrationPatch` to a file or multi-file workspace directory on disk (without writing).
pub fn apply_migration_patch_path(
    path: &Path,
    patch: &MigrationPatch,
    require_equiv: bool,
) -> Result<MigrationApplyReport, String> {
    let ws = load_workspace(path).map_err(|e| e.to_string())?;
    apply_migration_patch_loaded(&ws, patch, require_equiv)
}

fn find_fn_in_workspace<'a>(ws: &'a LoadedWorkspace, symbol: &str) -> Option<(PathBuf, &'a FnDef)> {
    let (want_mod, bare) = match symbol.rsplit_once("::") {
        Some((m, n)) => (Some(m), n),
        None => (None, symbol),
    };
    for (mod_name, (path, _, module)) in &ws.files {
        if let Some(wm) = want_mod
            && mod_name != wm
        {
            continue;
        }
        for item in &module.items {
            if let Item::Fn(f) = item
                && f.name == bare
            {
                return Some((path.clone(), f));
            }
        }
    }
    None
}

fn reload_virtual(
    entry_path: &Path,
    files: &BTreeMap<PathBuf, String>,
) -> Result<LoadedWorkspace, String> {
    let mut sources = Sources::default();
    for (p, src) in files {
        sources.insert(p.as_path(), src.clone());
    }
    sources.load(entry_path).map_err(String::from)
}

fn append_param_and_arg(
    source: &mut String,
    is_decl_file: bool,
    fn_name: &str,
    param_name: &str,
    param_ty: &str,
    default_expr: &str,
) -> Result<bool, String> {
    let tokens = tokenize(source).map_err(|e| e.message)?;
    let mut stack = Vec::new();
    let mut insertions = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        match &token.kind {
            TokenKind::LParen => stack.push(i),
            TokenKind::RParen => {
                let open = stack.pop().ok_or("unmatched parenthesis")?;
                if open == 0 {
                    continue;
                }
                let matches_name =
                    matches!(&tokens[open - 1].kind, TokenKind::Ident(w) if w == fn_name);
                if !matches_name {
                    continue;
                }
                let is_decl = open >= 2 && tokens[open - 2].kind == TokenKind::Fn;
                if is_decl && !is_decl_file {
                    continue;
                }
                // Skip method calls like `obj.foo(...)` (preceded by Dot).
                if !is_decl && open >= 2 && tokens[open - 2].kind == TokenKind::Dot {
                    continue;
                }
                let suffix = if is_decl {
                    format!("{param_name}: {param_ty}")
                } else {
                    default_expr.to_owned()
                };
                let separator = match tokens[i - 1].kind {
                    TokenKind::LParen => "",
                    TokenKind::Comma => " ",
                    _ => ", ",
                };
                insertions.push((token.span.start, format!("{separator}{suffix}")));
            }
            _ => {}
        }
    }
    if insertions.is_empty() {
        return Ok(false);
    }
    for (offset, text) in insertions.into_iter().rev() {
        source.insert_str(offset, &text);
    }
    Ok(true)
}

pub fn apply_migration_patch_loaded(
    initial_ws: &LoadedWorkspace,
    patch: &MigrationPatch,
    require_equiv: bool,
) -> Result<MigrationApplyReport, String> {
    if patch.schema != MIGRATION_PATCH_SCHEMA {
        return Err(format!(
            "unsupported migration patch schema '{}' (expected '{MIGRATION_PATCH_SCHEMA}')",
            patch.schema
        ));
    }

    let entry_path = initial_ws.files[&initial_ws.entry_module].0.clone();
    let original_files: BTreeMap<PathBuf, String> = initial_ws
        .files
        .values()
        .map(|(p, src, _)| (p.clone(), src.clone()))
        .collect();
    let mut current_files = original_files.clone();
    let mut current_ws = reload_virtual(&entry_path, &current_files)?;

    let mut applied_entries = Vec::new();
    let mut replaced_body_fns = BTreeSet::new();
    let mut errors = Vec::new();

    for entry in &patch.entries {
        match entry {
            MigrationEntry::Rename {
                from_symbol,
                from_hash,
                to_symbol,
            } => {
                let Some((decl_path, target_fn)) = find_fn_in_workspace(&current_ws, from_symbol)
                else {
                    errors.push(format!("SYMBOL_NOT_FOUND: `{from_symbol}`"));
                    break;
                };
                let actual_hash = to_hex(&alpha_fn_digest(target_fn));
                if let Some(expected) = from_hash
                    && expected != &actual_hash
                {
                    errors.push(format!(
                        "HASH_MISMATCH on `{from_symbol}`: expected {expected}, found {actual_hash}"
                    ));
                    break;
                }
                let bare_old = from_symbol.rsplit("::").next().unwrap();
                let bare_new = to_symbol.rsplit("::").next().unwrap();
                let updated =
                    match virtual_rename(&current_ws, &decl_path, bare_old, bare_new, |p| {
                        current_files.contains_key(p)
                    }) {
                        Ok(map) => map,
                        Err(e) => {
                            errors.push(format!(
                                "RENAME_FAILED `{from_symbol}` -> `{to_symbol}`: {e}"
                            ));
                            break;
                        }
                    };
                let touched = updated.len();
                for (p, text) in updated {
                    current_files.insert(p, text);
                }
                match reload_virtual(&entry_path, &current_files) {
                    Ok(ws) => current_ws = ws,
                    Err(e) => {
                        errors.push(format!("RELOAD_FAILED after rename `{from_symbol}`: {e}"));
                        break;
                    }
                }
                applied_entries.push(AppliedEntry {
                    kind: "rename".into(),
                    from_symbol: from_symbol.clone(),
                    to_symbol: to_symbol.clone(),
                    hash_verified: from_hash.is_some(),
                    files_touched: touched,
                });
            }
            MigrationEntry::AddParam {
                from_symbol,
                from_hash,
                to_symbol,
                param_name,
                param_ty,
                default_expr,
            } => {
                let Some((decl_path, target_fn)) = find_fn_in_workspace(&current_ws, from_symbol)
                else {
                    errors.push(format!("SYMBOL_NOT_FOUND: `{from_symbol}`"));
                    break;
                };
                let actual_hash = to_hex(&alpha_fn_digest(target_fn));
                if let Some(expected) = from_hash
                    && expected != &actual_hash
                {
                    errors.push(format!(
                        "HASH_MISMATCH on `{from_symbol}`: expected {expected}, found {actual_hash}"
                    ));
                    break;
                }
                let bare_old = from_symbol.rsplit("::").next().unwrap();
                let bare_new = to_symbol.rsplit("::").next().unwrap();
                let mut touched_paths = BTreeSet::new();
                if bare_old != bare_new {
                    let updated =
                        match virtual_rename(&current_ws, &decl_path, bare_old, bare_new, |p| {
                            current_files.contains_key(p)
                        }) {
                            Ok(map) => map,
                            Err(e) => {
                                errors.push(format!(
                                    "RENAME_FAILED `{from_symbol}` -> `{to_symbol}`: {e}"
                                ));
                                break;
                            }
                        };
                    for (p, text) in updated {
                        touched_paths.insert(p.clone());
                        current_files.insert(p, text);
                    }
                }
                let mut failed = false;
                for (p, src) in &mut current_files {
                    match append_param_and_arg(
                        src,
                        *p == decl_path,
                        bare_new,
                        param_name,
                        param_ty,
                        default_expr,
                    ) {
                        Ok(true) => {
                            touched_paths.insert(p.clone());
                        }
                        Ok(false) => {}
                        Err(e) => {
                            errors.push(format!("ADD_PARAM_FAILED on `{to_symbol}`: {e}"));
                            failed = true;
                            break;
                        }
                    }
                }
                if failed {
                    break;
                }
                match reload_virtual(&entry_path, &current_files) {
                    Ok(ws) => current_ws = ws,
                    Err(e) => {
                        errors.push(format!("RELOAD_FAILED after add_param `{to_symbol}`: {e}"));
                        break;
                    }
                }
                applied_entries.push(AppliedEntry {
                    kind: "add_param".into(),
                    from_symbol: from_symbol.clone(),
                    to_symbol: to_symbol.clone(),
                    hash_verified: from_hash.is_some(),
                    files_touched: touched_paths.len(),
                });
            }
            MigrationEntry::ReplaceBody {
                from_symbol,
                from_hash,
                new_body,
            } => {
                if let Err(e) = parse_block_str(new_body) {
                    errors.push(format!("INVALID_BODY on `{from_symbol}`: {}", e.message));
                    break;
                }
                let Some((decl_path, target_fn)) = find_fn_in_workspace(&current_ws, from_symbol)
                else {
                    errors.push(format!("SYMBOL_NOT_FOUND: `{from_symbol}`"));
                    break;
                };
                let actual_hash = to_hex(&alpha_fn_digest(target_fn));
                if let Some(expected) = from_hash
                    && expected != &actual_hash
                {
                    errors.push(format!(
                        "HASH_MISMATCH on `{from_symbol}`: expected {expected}, found {actual_hash}"
                    ));
                    break;
                }
                let body_ref = target_fn.body.clone();
                let src = current_files.get(&decl_path).cloned().unwrap_or_default();
                let range = match Edits::of(&src).and_then(|e| e.block_range(&body_ref)) {
                    Ok(r) => r,
                    Err(e) => {
                        errors.push(format!("BODY_RANGE_FAILED on `{from_symbol}`: {e}"));
                        break;
                    }
                };
                let mut updated = src;
                updated.replace_range(range, new_body);
                current_files.insert(decl_path, updated);
                match reload_virtual(&entry_path, &current_files) {
                    Ok(ws) => current_ws = ws,
                    Err(e) => {
                        errors.push(format!(
                            "RELOAD_FAILED after replace_body `{from_symbol}`: {e}"
                        ));
                        break;
                    }
                }
                replaced_body_fns.insert(from_symbol.rsplit("::").next().unwrap().to_owned());
                applied_entries.push(AppliedEntry {
                    kind: "replace_body".into(),
                    from_symbol: from_symbol.clone(),
                    to_symbol: from_symbol.clone(),
                    hash_verified: from_hash.is_some(),
                    files_touched: 1,
                });
            }
        }
    }

    let mut diff_verify_equivalent = Vec::new();
    let mut diff_verify_divergent = Vec::new();
    let mut diff_verify_contract_weakened = Vec::new();

    if errors.is_empty() {
        // Gate 1: Full Tier 0 + Tier 1 Z3 analysis of migrated workspace.
        let report = acp::analyze_module(&current_ws.merged);
        if report.tier0.has_errors() {
            for d in report
                .tier0
                .diagnostics
                .iter()
                .filter(|d| d.severity == "ERROR")
            {
                errors.push(format!("[{}] {}: {}", d.code, d.symbol, d.message));
            }
        }
        for v in &report.tier1 {
            if v.status.blocks_codegen() {
                errors.push(format!(
                    "Z3_PROOF_FAILED on `{}`: {}",
                    v.fn_name,
                    v.status.as_str()
                ));
            }
        }

        // Gate 2: Z3 `diff-verify` equivalence + Axiom Lock contract preservation.
        let dv = diff_verify_parsed(&initial_ws.merged, &current_ws.merged);
        for f in &dv.functions {
            match f.status {
                DiffStatus::Equivalent => diff_verify_equivalent.push(f.fn_name.clone()),
                DiffStatus::ContractWeakened => {
                    diff_verify_contract_weakened.push(f.fn_name.clone());
                    errors.push(format!(
                        "AXIOM_LOCK_VIOLATION on `{}`: {}",
                        f.fn_name, f.detail
                    ));
                }
                DiffStatus::Divergent => {
                    // Only flag Divergent if signature arity stayed the same (not an intentional AddParam)
                    // and either `require_equiv` was requested or this was a `ReplaceBody` rule!
                    let is_arity_change = f.detail.starts_with("parameter count changed");
                    if !is_arity_change {
                        diff_verify_divergent.push(f.fn_name.clone());
                        if require_equiv || replaced_body_fns.contains(&f.fn_name) {
                            errors.push(format!(
                                "DIFF_VERIFY_DIVERGENT on `{}`: {}",
                                f.fn_name, f.detail
                            ));
                        }
                    }
                }
                DiffStatus::OnlyInOld | DiffStatus::OnlyInNew | DiffStatus::Unchecked => {}
            }
        }
    }

    let committed = errors.is_empty();
    let changed_files: BTreeMap<String, String> = if committed {
        current_files
            .into_iter()
            .filter(|(p, text)| original_files.get(p) != Some(text))
            .map(|(p, text)| (p.display().to_string(), text))
            .collect()
    } else {
        BTreeMap::new()
    };

    let summary = if committed {
        format!(
            "MIGRATION COMMITTED ({} rule(s), {} file(s) changed | diff-verify equivalent: {})",
            applied_entries.len(),
            changed_files.len(),
            diff_verify_equivalent.len()
        )
    } else {
        format!(
            "MIGRATION ROLLED BACK ({} error(s): {})",
            errors.len(),
            errors.first().map(String::as_str).unwrap_or("unknown")
        )
    };

    Ok(MigrationApplyReport {
        schema: MIGRATION_PATCH_SCHEMA.to_owned(),
        committed,
        applied_entries,
        changed_files,
        diff_verify_equivalent,
        diff_verify_divergent,
        diff_verify_contract_weakened,
        errors,
        summary,
    })
}

pub fn render_migration_patch_json(patch: &MigrationPatch) -> Result<String, String> {
    serde_json::to_string_pretty(patch).map_err(|e| e.to_string())
}

pub fn render_migration_report_json(report: &MigrationApplyReport) -> Result<String, String> {
    serde_json::to_string_pretty(report).map_err(|e| e.to_string())
}
