use crate::acp::{self, FullCheckReport};
use crate::ai::evidence::{self, EditScope};
use crate::ai::program::{LinkedProgram, Program, SessionProgram};
use crate::ast::*;
use crate::check::{check_module, CheckResult};
use crate::fmt;
use crate::incremental::IncrementalDb;
use crate::json;
use crate::parser::{parse_block_str, parse_expr_str, parse_module};
use crate::rewrite::{accept, rewrite, Edits};
use crate::smt::index::{walk_block, Node};
use crate::smt::{FnVerification, VerifyStatus};
use std::collections::BTreeMap;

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
    } = validate(
        &orig,
        &patched,
        &report.tier0,
        &report.tier1,
        fill,
        EditScope::Entry,
    );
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
    before: &SessionProgram,
    after: &SessionProgram,
    cache: &mut IncrementalDb,
    fill: bool,
    declarations: bool,
) -> Result<usize, String> {
    let report = cache
        .check_candidate(after.whole(), (!declarations).then_some(before.whole()))
        .map_err(|errors| safety_error(&errors))?;
    validate(
        before,
        after,
        &report.tier0,
        &report.verifications,
        fill,
        if declarations {
            EditScope::Declarations
        } else {
            EditScope::Graph
        },
    )
    .rejection
    .map_or(Ok(report.cache_hits), Err)
}

struct Validation {
    axioms_preserved: bool,
    rejection: Option<String>,
}

fn safety_error(tier0: &CheckResult) -> String {
    format!("{} Tier 0 safety error(s)", evidence::tier0_errors(tier0))
}

fn validate(
    before: &impl LinkedProgram,
    after: &impl LinkedProgram,
    tier0: &CheckResult,
    tier1: &[FnVerification],
    fill: bool,
    scope: EditScope,
) -> Validation {
    let changed = evidence::changed_promise(before, after, scope);
    let axioms_preserved = changed.is_none();
    let rejection = if tier0.has_errors() {
        Some(safety_error(tier0))
    } else if let Some(name) = changed {
        let name = before.own_name(&name).unwrap_or(&name);
        Some(format!(
            "the signature or contract of `{name}` has changed, or a contract that calls `{name}` now means something else"
        ))
    } else if invalid_holes(before.whole(), after.whole(), tier0, fill) {
        Some("the patch adds a hole".into())
    } else if tier1.iter().any(|v| v.status == VerifyStatus::ProofFailed)
        || newly_blocked(before.whole(), after.whole(), tier1).is_some()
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

// The checker numbers anonymous holes across the module. Filling an earlier
// one changes those IDs, and an explicit name can itself be `hole_N`.
fn body_holes(module: &Module) -> BTreeMap<(&str, Option<&str>), usize> {
    let mut counts = BTreeMap::new();
    for (_, f) in evidence::functions(&module.items) {
        walk_block(&f.body, &mut |node| {
            if let Node::Expr(Expr::Hole { name, .. }) = node {
                *counts
                    .entry((f.name.as_str(), name.as_deref()))
                    .or_default() += 1;
            }
        });
    }
    counts
}

fn invalid_holes(before: &Module, after: &Module, tier0: &CheckResult, fill: bool) -> bool {
    let new = &tier0.holes;
    let after = body_holes(after);
    // Both multisets must be empty: the checker and syntax distinguish
    // anonymous holes differently. A fill must still prove a strict decrease.
    if !fill && new.is_empty() && after.is_empty() {
        return false;
    }
    let mut old = check_module(before).holes;
    if fill {
        if new.len() >= old.len() {
            return true;
        }
    } else {
        // Other edits, including whole-body replacements, must still preserve
        // each surviving checker's ID and its containing function.
        for hole in new {
            let Some(at) = old
                .iter()
                .position(|h| h.fn_name == hole.fn_name && h.id == hole.id)
            else {
                return true;
            };
            old.swap_remove(at);
        }
    }
    let before = body_holes(before);
    (fill && before == after)
        || after
            .iter()
            .any(|(key, count)| before.get(key).is_none_or(|n| n < count))
}

/// A function without the proof that it needs, if the patch has changed it or it had the proof.
fn newly_blocked(old: &Module, new: &Module, tier1: &[FnVerification]) -> Option<String> {
    let blocked = |results: &[FnVerification]| -> Vec<String> {
        let blocked = results.iter().filter(|v| v.status.blocks_codegen());
        blocked.map(|v| v.fn_name.clone()).collect()
    };
    let mut now = blocked(tier1);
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
    let before = acp::Verification::check(old);
    // An error stops the proofs, so nobody knows what they would have said.
    let known = blocked(&before.tier1);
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
            // Generated hole IDs count across the module, not from the start
            // of each function. Resolve them before walking the mutable AST.
            let position = if numbered_hole(hole_id) {
                let report = check_module(&wanted);
                let mut matches = report
                    .holes
                    .iter()
                    .filter(|h| h.fn_name == *fn_name && h.id == *hole_id);
                let hit = matches.next().ok_or_else(|| {
                    format!("typed hole `?{hole_id}` not found in function '{fn_name}'")
                })?;
                if matches.next().is_some() {
                    return Err(format!(
                        "ambiguous typed hole `?{hole_id}` in function '{fn_name}'"
                    ));
                }
                Some((hit.line, hit.col))
            } else {
                None
            };
            let f = target(&mut wanted, fn_name)?;
            let hole = replace_hole(f, hole_id, position, replacement)?;
            let range = edits.hole_range(&hole)?;
            let bare = Edits::of(src)?.replacing(range.clone(), expr_src.trim())?;
            if let Ok(text) = accept(src, bare, &wanted) {
                return Ok((text, fn_name.clone(), "fill_hole".into()));
            }
            edits.replace(range, format!("({})", expr_src.trim()));
            (fn_name.clone(), "fill_hole")
        }
        PatchOp::ReplaceBody { fn_name, body_src } => {
            let new_body = replacement_body(body_src)?;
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

fn replacement_body(body_src: &str) -> Result<Block, String> {
    parse_block_str(body_src).map_err(|e| {
        format!(
            "patch body parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })
}

/// Use one set of original source ranges for disjoint function replacements.
pub(super) fn replace_bodies(
    src: &str,
    bodies: BTreeMap<&str, impl AsRef<str>>,
) -> Result<String, String> {
    let (module, ranges) = crate::parser::parse_with_ranges(src).map_err(source_error)?;
    replace_parsed_bodies(src, &module, &ranges, bodies, true).map(|(text, _, _)| text)
}

pub(super) fn replace_parsed_bodies(
    src: &str,
    original: &Module,
    ranges: &[std::ops::Range<usize>],
    mut bodies: BTreeMap<&str, impl AsRef<str>>,
    batch: bool,
) -> Result<(String, Module, crate::workspace::ItemRanges), String> {
    let mut edits = Vec::with_capacity(bodies.len());
    let mut replacements = BTreeMap::new();
    for (index, (item, declaration)) in original.items.iter().zip(ranges).enumerate() {
        let Item::Fn(f) = item else { continue };
        let Some(text) = bodies.remove(f.name.as_str()) else {
            continue;
        };
        let text = text.as_ref();
        let body = replacement_body(text)?;
        // A top-level function ends at its block's closing brace. The
        // parser already excluded trailing comments and whitespace.
        let range = f.body.span.start..declaration.end;
        // A comment added to another body must not mask a deletion here.
        if batch {
            crate::rewrite::keeps_parsed_comments(&src[range.clone()], text)?;
        }
        edits.push((range, text.trim().to_owned()));
        replacements.insert(index, body);
    }
    if let Some(name) = bodies.keys().next() {
        return Err(format!(
            "function '{name}' not found in module '{}'",
            original.name
        ));
    }
    crate::rewrite::accept_parsed(
        src,
        Edits::apply_ranges(src, edits)?,
        original,
        &replacements,
    )
}

pub(super) fn parse_source(src: &str) -> Result<Module, String> {
    parse_module(src).map_err(source_error)
}

fn source_error(e: crate::parser::ParseError) -> String {
    format!(
        "source parse error at {}:{}: {}",
        e.span.line, e.span.col, e.message
    )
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

pub(super) fn numbered_hole(id: &str) -> bool {
    id.strip_prefix("hole_")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn replace_hole(
    f: &mut FnDef,
    id: &str,
    position: Option<(usize, usize)>,
    replacement: Expr,
) -> Result<Expr, String> {
    let mut replacement = Some(replacement);
    let mut replaced = None;
    crate::opt::walk::each_expr(&mut f.body, &mut |expr| {
        let Expr::Hole { name, span } = expr else {
            return replacement.is_some();
        };
        let matches = match position {
            Some(at) => at == (span.line, span.col),
            None => id == "*" || name.as_deref() == Some(id),
        };
        if matches {
            if let Some(value) = replacement.take() {
                replaced = Some(std::mem::replace(expr, value));
            }
        }
        false
    });
    replaced.ok_or_else(|| format!("typed hole `?{id}` not found in function '{}'", f.name))
}
