use crate::acp::{self, FullCheckReport};
use crate::ai::evidence::{self, EditScope};
use crate::ai::program::{Loaded, Program};
use crate::ast::*;
use crate::check::{check_module, TypedHoleInfo};
use crate::fmt;
use crate::incremental::IncrementalDb;
use crate::json;
use crate::parser::{parse_block_str, parse_expr_str, parse_module};
use crate::rewrite::{accept, rewrite, Edits};
use crate::smt::{FnVerification, VerifyStatus};

#[derive(Debug, Clone)]
pub enum PatchOp {
    FillHole {
        fn_name: String,
        hole_id: String,
        expr_src: String,
    },
    ReplaceBody {
        fn_name: String,
        body_src: String,
    },
    AddGuard {
        fn_name: String,
        cond_src: String,
        return_expr_src: String,
    },
    AddFn {
        fn_src: String,
    },
    AddTest {
        test_src: String,
    },
    Batch(Vec<PatchOp>),
}

#[derive(Debug, Clone)]
pub struct PatchOutcome {
    pub committed: bool,
    pub axioms_preserved: bool,
    pub fn_name: String,
    pub op_kind: String,
    pub patched_source: String,
    pub report: FullCheckReport,
    /// What `report` says about the proof of the function `fn_name`.
    pub verification: Option<FnVerification>,
    pub check_json: String,
    pub summary: String,
}

/// Apply an atomic AST-level semantic patch (or batch of patches) with Axiom Lock & transactional verification.
/// If Tier 0 fails or Tier 1 Z3 proof fails, `committed` is false (caller must not overwrite disk).
///
/// `src` is the text of a file that imports nothing but the standard library.
pub fn apply_transactional_patch(src: &str, op: &PatchOp) -> Result<PatchOutcome, String> {
    apply_patch(&Program::alone(), src, op)
}

/// `apply_transactional_patch` for the text `src` of the file of `program`.
pub fn apply_patch(program: &Program, src: &str, op: &PatchOp) -> Result<PatchOutcome, String> {
    let orig = program.load(src)?;
    let (patched_source, fn_name, op_kind) = apply_patch_op(src, op)?;
    let patched = program.load(&patched_source)?;
    let report = patched.analyze();
    let fill = matches!(op, PatchOp::FillHole { .. });
    let Validation {
        axioms_preserved,
        rejection,
    } = validate(&orig, &patched, &report, fill, EditScope::Entry);
    let committed = rejection.is_none();
    let verification = patched.verification(&report, &fn_name).cloned();
    let summary = if let Some(reason) = rejection {
        format!("ROLLED BACK ({op_kind}) on `{fn_name}` | {reason}")
    } else {
        let target_status = verification
            .as_ref()
            .map_or("Tier 0 Checked", |v| v.status.badge());
        format!(
            "COMMITTED ({op_kind}) on `{fn_name}` | Axioms Locked: true | Verification: {target_status}"
        )
    };

    Ok(PatchOutcome {
        committed,
        axioms_preserved,
        fn_name,
        op_kind,
        patched_source: if committed {
            patched_source
        } else {
            src.to_string()
        },
        check_json: acp::render_check_json(&report),
        report,
        verification,
        summary,
    })
}

/// Check body edits in a fixed graph. The caller owns the draft cache even on rejection.
pub(super) fn validate_graph(
    before: &Loaded,
    after: &Loaded,
    cache: &mut IncrementalDb,
    fill: bool,
) -> Result<usize, String> {
    let (report, hits, _, _) = acp::analyze_module_incremental(cache, after.whole());
    validate(before, after, &report, fill, EditScope::Graph)
        .rejection
        .map_or(Ok(hits), Err)
}

struct Validation {
    axioms_preserved: bool,
    rejection: Option<String>,
}

fn validate(
    before: &Loaded,
    after: &Loaded,
    report: &FullCheckReport,
    fill: bool,
    scope: EditScope,
) -> Validation {
    let changed = evidence::changed_promise(before, after, scope);
    let axioms_preserved = changed.is_none();
    let rejection = if report.tier0.has_errors() {
        Some(format!(
            "{} Tier 0 safety error(s)",
            evidence::error_count(report)
        ))
    } else if let Some(name) = changed {
        let name = before.own_name(&name).unwrap_or(&name);
        Some(format!(
            "the signature or contract of `{name}` has changed, or a contract that calls `{name}` now means something else"
        ))
    } else if invalid_holes(before.whole(), report, fill) {
        Some("the patch adds a hole".into())
    } else if report
        .tier1
        .iter()
        .any(|v| v.status == VerifyStatus::ProofFailed)
        || newly_blocked(before.whole(), after.whole(), report).is_some()
    {
        Some("Tier 1 Z3 proof failed or is missing".into())
    } else {
        None
    };
    Validation {
        axioms_preserved,
        rejection,
    }
}

fn invalid_holes(before: &Module, report: &FullCheckReport, fill: bool) -> bool {
    let mut old_holes = check_module(before).holes;
    let new_hole = report.tier0.holes.iter().any(|hole| {
        let same = |old: &TypedHoleInfo| old.fn_name == hole.fn_name && old.id == hole.id;
        let old = old_holes.iter().position(same);
        old.map(|at| old_holes.swap_remove(at)).is_none()
    });
    new_hole || (fill && old_holes.is_empty())
}

/// A function without the proof that it needs, if the patch has changed it or it had the proof.
fn newly_blocked(old: &Module, new: &Module, report: &FullCheckReport) -> Option<String> {
    let blocked = |report: &FullCheckReport| -> Vec<String> {
        let blocked = report.tier1.iter().filter(|v| v.status.blocks_codegen());
        blocked.map(|v| v.fn_name.clone()).collect()
    };
    let mut now = blocked(report);
    let kept = |name: &String| {
        let same = |a: &Item| old.items.iter().any(|b| fmt::same_meaning(a, b));
        let functions = new.items.iter();
        let mut functions = functions.filter(|it| matches!(it, Item::Fn(f) if f.name == *name));
        functions.all(same)
    };
    if let Some(at) = now.iter().position(|name| !kept(name)) {
        return Some(now.swap_remove(at));
    }
    if now.is_empty() {
        return None;
    }
    let before = acp::analyze_module(old);
    // An error stops the proofs, so nobody knows what they would have said.
    let known = blocked(&before);
    now.into_iter()
        .find(|name| !before.tier0.has_errors() && !known.contains(name))
}

/// `src` with `op` in it, and the name and the kind of what has changed.
pub(super) fn apply_patch_op(src: &str, op: &PatchOp) -> Result<(String, String, String), String> {
    if let PatchOp::Batch(ops) = op {
        let mut text = src.to_string();
        let mut last_name = parse_source(src)?.name;
        for sub in ops {
            (text, last_name, _) = apply_patch_op(&text, sub)?;
        }
        return Ok((text, last_name, format!("batch({})", ops.len())));
    }
    let mut wanted = parse_source(src)?;
    let mut edits = Edits::of(src)?;
    let (name, kind) = match op {
        PatchOp::Batch(_) => unreachable!(),
        PatchOp::AddFn { fn_src } => {
            let Item::Fn(new_fn) = parse_item(fn_src, "AddFn", "a `fn ...` declaration")? else {
                return Err("AddFn expected a `fn ...` declaration".into());
            };
            let name = new_fn.name.clone();
            if functions(&mut wanted).any(|f| f.name == name) {
                return Err(format!(
                    "function `{name}` already exists (use ReplaceBody)"
                ));
            }
            wanted = with_item(src, fn_src)?;
            edits.append(fn_src);
            (name, "add_fn")
        }
        PatchOp::AddTest { test_src } => {
            let block = "a `test \"...\" { ... }` block";
            let Item::Test(new_test) = parse_item(test_src, "AddTest", block)? else {
                return Err(format!("AddTest expected {block}"));
            };
            wanted = with_item(src, test_src)?;
            edits.append(test_src);
            (new_test.name, "add_test")
        }
        PatchOp::FillHole {
            fn_name,
            hole_id,
            expr_src,
        } => {
            let replacement = parse_expr_str(expr_src).map_err(|e| {
                format!(
                    "patch expression parse error at {}:{}: {}",
                    e.span.line, e.span.col, e.message
                )
            })?;
            let mut search = HoleSearch::default();
            let body = &mut target(&mut wanted, fn_name)?.body;
            replace_hole_in_block(body, hole_id, &replacement, &mut search);
            let hole = search.replaced.ok_or_else(|| {
                format!("typed hole `?{hole_id}` not found in function '{fn_name}'")
            })?;
            let range = edits.hole_range(&hole)?;
            let bare = Edits::of(src)?.replacing(range.clone(), expr_src.trim())?;
            if let Ok(text) = accept(src, bare, &wanted) {
                return Ok((text, fn_name.clone(), "fill_hole".into()));
            }
            edits.replace(range, format!("({})", expr_src.trim()));
            (fn_name.clone(), "fill_hole")
        }
        PatchOp::ReplaceBody { fn_name, body_src } => {
            let new_body = parse_block_str(body_src).map_err(|e| {
                format!(
                    "patch body parse error at {}:{}: {}",
                    e.span.line, e.span.col, e.message
                )
            })?;
            let body = &mut target(&mut wanted, fn_name)?.body;
            edits.replace(edits.block_range(body)?, body_src.trim());
            *body = new_body;
            (fn_name.clone(), "replace_body")
        }
        PatchOp::AddGuard {
            fn_name,
            cond_src,
            return_expr_src,
        } => {
            parse_expr_str(cond_src)
                .map_err(|e| format!("guard condition parse error: {}", e.message))?;
            parse_expr_str(return_expr_src)
                .map_err(|e| format!("guard return expr parse error: {}", e.message))?;
            let guard = parse_block_str(&format!(
                "{{ if ({cond_src}) {{ return ({return_expr_src}); }} return; }}"
            ))
            .map_err(|e| format!("guard parse error: {}", e.message))?;
            let guard = guard.stmts.into_iter().next();
            let guard = guard.ok_or("the guard is not a statement")?;
            target(&mut wanted, fn_name)?.body.stmts.insert(0, guard);
            return Ok((rewrite(src, &wanted)?, fn_name.clone(), "add_guard".into()));
        }
    };
    Ok((accept(src, edits.apply()?, &wanted)?, name, kind.into()))
}

pub(super) fn parse_source(src: &str) -> Result<Module, String> {
    parse_module(src).map_err(|e| {
        format!(
            "source parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })
}

/// The one item in `src`.
fn parse_item(src: &str, op: &str, expected: &str) -> Result<Item, String> {
    let module = parse_module(&format!("module __patch_tmp\n{src}\n")).map_err(|e| {
        format!(
            "{op} parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;
    match <[Item; 1]>::try_from(module.items) {
        Ok([item]) if module.imports.is_empty() => Ok(item),
        _ => Err(format!("{op} expected {expected} and nothing else")),
    }
}

/// The program `src` with `item` at its end.
fn with_item(src: &str, item: &str) -> Result<Module, String> {
    let mut wanted = parse_source(src)?;
    let added = parse_module(&format!("module {}\n{item}\n", wanted.name));
    let added = added.map_err(|e| e.message)?;
    wanted.items.extend(added.items);
    wanted.public_symbols.extend(added.public_symbols);
    wanted.private_symbols.extend(added.private_symbols);
    Ok(wanted)
}

fn functions(module: &mut Module) -> impl Iterator<Item = &mut FnDef> {
    module.items.iter_mut().filter_map(|item| match item {
        Item::Fn(f) => Some(f),
        _ => None,
    })
}

fn target<'a>(module: &'a mut Module, fn_name: &str) -> Result<&'a mut FnDef, String> {
    let missing = format!("function '{fn_name}' not found in module '{}'", module.name);
    functions(module).find(|f| f.name == fn_name).ok_or(missing)
}

pub fn render_patch_json(out: &PatchOutcome) -> String {
    format!(
        "{{\n  \"committed\": {},\n  \"axioms_preserved\": {},\n  \"fn\": {},\n  \"op\": {},\n  \"summary\": {},\n  \"verification\": {}\n}}",
        out.committed,
        out.axioms_preserved,
        json::esc(&out.fn_name),
        json::esc(&out.op_kind),
        json::esc(&out.summary),
        out.check_json
    )
}

#[derive(Default)]
struct HoleSearch {
    seen: usize,
    replaced: Option<Expr>,
}

fn replace_hole_in_block(
    blk: &mut Block,
    hole_id: &str,
    rep: &Expr,
    search: &mut HoleSearch,
) -> bool {
    for stmt in &mut blk.stmts {
        if replace_hole_in_stmt(stmt, hole_id, rep, search) {
            return true;
        }
    }
    if let Some(ref mut tail) = blk.tail {
        return replace_hole_in_expr(tail, hole_id, rep, search);
    }
    false
}

fn replace_hole_in_stmt(
    stmt: &mut Stmt,
    hole_id: &str,
    rep: &Expr,
    search: &mut HoleSearch,
) -> bool {
    match stmt {
        Stmt::Let { value, .. } => replace_hole_in_expr(value, hole_id, rep, search),
        Stmt::Assign { value, .. } => replace_hole_in_expr(value, hole_id, rep, search),
        Stmt::Return { value: Some(v), .. } => replace_hole_in_expr(v, hole_id, rep, search),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            replace_hole_in_expr(cond, hole_id, rep, search)
                || replace_hole_in_block(then_blk, hole_id, rep, search)
                || else_blk
                    .as_mut()
                    .map(|eb| replace_hole_in_block(eb, hole_id, rep, search))
                    .unwrap_or(false)
        }
        Stmt::While { cond, body, .. } => {
            replace_hole_in_expr(cond, hole_id, rep, search)
                || replace_hole_in_block(body, hole_id, rep, search)
        }
        Stmt::ForRange {
            start, end, body, ..
        } => {
            replace_hole_in_expr(start, hole_id, rep, search)
                || replace_hole_in_expr(end, hole_id, rep, search)
                || replace_hole_in_block(body, hole_id, rep, search)
        }
        Stmt::ExprStmt { expr, .. } => replace_hole_in_expr(expr, hole_id, rep, search),
        _ => false,
    }
}

fn replace_hole_in_expr(
    expr: &mut Expr,
    hole_id: &str,
    rep: &Expr,
    search: &mut HoleSearch,
) -> bool {
    if let Expr::Hole { name, .. } = expr {
        search.seen += 1;
        let cur_id = name
            .clone()
            .unwrap_or_else(|| format!("hole_{}", search.seen));
        if hole_id == "*" || hole_id == cur_id {
            search.replaced = Some(std::mem::replace(expr, rep.clone()));
            return true;
        }
        return false;
    }
    match expr {
        Expr::Unary { expr: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. }
        | Expr::Old(inner, _) => replace_hole_in_expr(inner, hole_id, rep, search),
        Expr::Binary { lhs, rhs, .. } => {
            replace_hole_in_expr(lhs, hole_id, rep, search)
                || replace_hole_in_expr(rhs, hole_id, rep, search)
        }
        Expr::TableIndex { key, .. } => replace_hole_in_expr(key, hole_id, rep, search),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => fields
            .iter_mut()
            .any(|(_, v)| replace_hole_in_expr(v, hole_id, rep, search)),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => args
            .iter_mut()
            .any(|a| replace_hole_in_expr(&mut a.expr, hole_id, rep, search)),
        Expr::TierRpc { body, .. } => replace_hole_in_block(body, hole_id, rep, search),
        Expr::Match {
            scrutinee, arms, ..
        } => {
            replace_hole_in_expr(scrutinee, hole_id, rep, search)
                || arms
                    .iter_mut()
                    .any(|a| replace_hole_in_expr(&mut a.body, hole_id, rep, search))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            replace_hole_in_expr(cond, hole_id, rep, search)
                || replace_hole_in_block(then_blk, hole_id, rep, search)
                || replace_hole_in_block(else_blk, hole_id, rep, search)
        }
        _ => false,
    }
}
