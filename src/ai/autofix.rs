use crate::acp::{self, FullCheckReport};
use crate::ast::*;
use crate::fmt;
use crate::json;
use crate::parser::{parse_expr_str, parse_module};
use crate::patch::{apply_transactional_patch, PatchOp};
use crate::smt::VerifyStatus;

#[derive(Debug, Clone)]
pub struct AutoFixReport {
    pub fixed_source: String,
    pub applied_fixes: Vec<String>,
    pub fully_clean: bool,
    pub fully_proven: bool,
    pub final_check: FullCheckReport,
}

/// Zero-Friction Auto-Repair & Contract Hole Synthesizer (`axiom fix`).
///
/// Iteratively repairs:
///   1. Missing `uses { ... }` effects & missing `fails { ... }` error declarations (Tier 0)
///   2. Missing `mut` / `take` call-site modifiers (Tier 0)
///   3. Incomplete typed holes `?hole` via Z3-verified SyGuS-lite candidate synthesis (Tier 1)
///   4. `u64_overflow` / `u64_underflow` failures via automatic guard / precondition synthesis (Tier 1)
pub fn auto_fix_source(src: &str) -> Result<AutoFixReport, String> {
    let mut cur_src = src.to_string();
    let mut applied_fixes: Vec<String> = Vec::new();

    for _round in 0..8 {
        let mut m = parse_module(&cur_src).map_err(|e| {
            format!(
                "parse error at {}:{}: {}",
                e.span.line, e.span.col, e.message
            )
        })?;
        let report = acp::analyze_module(&m);
        let mut changed = false;

        // Pass A: Tier 0 Auto-Repair (missing effects, missing failures, missing mut/take)
        if report.tier0.has_errors() {
            for diag in &report.tier0.diagnostics {
                match diag.code.as_str() {
                    "UNDECLARED_EFFECT" => {
                        if let Some(eff) = extract_quoted_effect(&diag.message) {
                            if let Some(f) = find_fn_mut(&mut m, &diag.symbol) {
                                if !f.uses.contains(&eff) {
                                    f.uses.push(eff.clone());
                                    applied_fixes.push(format!(
                                        "[Tier 0] Added missing capability `{}` to `fn {}`'s `uses {{ ... }}`",
                                        eff, f.name
                                    ));
                                    changed = true;
                                }
                            }
                        }
                    }
                    "UNDECLARED_FAILURE" => {
                        if let Some(err) = extract_quoted_failure(&diag.message) {
                            if let Some(f) = find_fn_mut(&mut m, &diag.symbol) {
                                if !f.fails.contains(&err) {
                                    f.fails.push(err.clone());
                                    applied_fixes.push(format!(
                                        "[Tier 0] Added missing error `{}` to `fn {}`'s `fails {{ ... }}`",
                                        err, f.name
                                    ));
                                    changed = true;
                                }
                            }
                        }
                    }
                    "MVS_MISSING_MUT" | "AFFINE_MISSING_TAKE" => {
                        let target_mode = if diag.code == "MVS_MISSING_MUT" {
                            ParamMode::Mut
                        } else {
                            ParamMode::Take
                        };
                        let fns_copy: Vec<FnDef> = m
                            .items
                            .iter()
                            .filter_map(|it| match it {
                                Item::Fn(f) => Some(f.clone()),
                                _ => None,
                            })
                            .collect();
                        if let Some(f) = find_fn_mut(&mut m, &diag.symbol) {
                            if fix_call_modes_in_block(&mut f.body, &fns_copy, target_mode) {
                                applied_fixes.push(format!(
                                    "[Tier 0] Inserted explicit `{}` at call site in `fn {}`",
                                    target_mode.prefix().trim(),
                                    f.name
                                ));
                                changed = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
            if changed {
                cur_src = fmt::format_module(&m);
                continue;
            }
            // Unrepairable Tier 0 error (e.g. secret leak or double-spend — intentionally requires human/AI redesign!)
            break;
        }

        // Pass B: SyGuS-lite Hole Synthesis backed by Z3 formal verification!
        if !report.tier0.holes.is_empty() {
            let hole = report.tier0.holes[0].clone();
            let candidates = build_hole_candidates(&hole.in_scope);
            for cand in candidates {
                if let Ok(outcome) = apply_transactional_patch(
                    &cur_src,
                    &PatchOp::FillHole {
                        fn_name: hole.fn_name.clone(),
                        hole_id: hole.id.clone(),
                        expr_src: cand.clone(),
                    },
                ) {
                    if outcome.committed && outcome.check_json.contains("\"PROVEN\"") {
                        applied_fixes.push(format!(
                            "[Tier 1 SyGuS] Synthesized & Z3-proved `?{}` = `{}` in `fn {}`",
                            hole.id, cand, hole.fn_name
                        ));
                        cur_src = outcome.patched_source;
                        changed = true;
                        break;
                    }
                }
            }
            if changed {
                continue;
            }
        }

        // Pass C: Tier 1 Z3 Overflow / Underflow Guard Auto-Synthesis!
        let failed_verif = report
            .tier1
            .iter()
            .find(|v| v.status == VerifyStatus::ProofFailed)
            .cloned();
        if let Some(fv) = failed_verif {
            if let Some(ref ce) = fv.counterexample {
                if let Some(fix_desc) = synthesize_overflow_guard(&mut m, &fv.fn_name, &ce.fault) {
                    applied_fixes.push(fix_desc);
                    cur_src = fmt::format_module(&m);
                    changed = true;
                }
            }
        }

        if !changed {
            break;
        }
    }

    let final_check = acp::analyze_source(&cur_src)?;
    let fully_clean = !final_check.tier0.has_errors() && final_check.tier0.holes.is_empty();
    let fully_proven = fully_clean
        && !final_check
            .tier1
            .iter()
            .any(|v| v.status == VerifyStatus::ProofFailed);

    Ok(AutoFixReport {
        fixed_source: cur_src,
        applied_fixes,
        fully_clean,
        fully_proven,
        final_check,
    })
}

pub fn render_autofix_json(rep: &AutoFixReport) -> String {
    format!(
        "{{\n  \"fully_clean\": {},\n  \"fully_proven\": {},\n  \"applied_fixes\": {},\n  \"fixed_source\": {},\n  \"final_check\": {}\n}}",
        rep.fully_clean,
        rep.fully_proven,
        json::str_array(&rep.applied_fixes),
        json::esc(&rep.fixed_source),
        acp::render_check_json(&rep.final_check)
    )
}

fn find_fn_mut<'a>(m: &'a mut Module, name: &str) -> Option<&'a mut FnDef> {
    m.items.iter_mut().find_map(|it| match it {
        Item::Fn(f) if f.name == name => Some(f),
        _ => None,
    })
}

fn extract_quoted_effect(msg: &str) -> Option<String> {
    // Matches `uses capability 'Clock'` or `requires effect 'Clock'`
    for marker in ["capability '", "effect '"] {
        if let Some(pos) = msg.find(marker) {
            let rest = &msg[pos + marker.len()..];
            if let Some(end) = rest.find('\'') {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

fn extract_quoted_failure(msg: &str) -> Option<String> {
    for marker in ["fails with '", "fail with '"] {
        if let Some(pos) = msg.find(marker) {
            let rest = &msg[pos + marker.len()..];
            if let Some(end) = rest.find('\'') {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

fn fix_call_modes_in_block(blk: &mut Block, all_fns: &[FnDef], mode: ParamMode) -> bool {
    let mut fixed = false;
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                fixed |= fix_call_modes_in_expr(value, all_fns, mode);
            }
            Stmt::Return { value: Some(v), .. } => {
                fixed |= fix_call_modes_in_expr(v, all_fns, mode);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                fixed |= fix_call_modes_in_expr(cond, all_fns, mode);
                fixed |= fix_call_modes_in_block(then_blk, all_fns, mode);
                if let Some(eb) = else_blk {
                    fixed |= fix_call_modes_in_block(eb, all_fns, mode);
                }
            }
            Stmt::While { body, .. } | Stmt::ForRange { body, .. } => {
                fixed |= fix_call_modes_in_block(body, all_fns, mode);
            }
            _ => {}
        }
    }
    if let Some(ref mut t) = blk.tail {
        fixed |= fix_call_modes_in_expr(t, all_fns, mode);
    }
    fixed
}

fn fix_call_modes_in_expr(expr: &mut Expr, all_fns: &[FnDef], mode: ParamMode) -> bool {
    let mut fixed = false;
    match expr {
        Expr::Call { callee, args, .. } => {
            if let Some(target) = all_fns.iter().find(|f| &f.name == callee) {
                for (arg, param) in args.iter_mut().zip(target.params.iter()) {
                    if param.mode == mode && arg.mode != mode {
                        arg.mode = mode;
                        fixed = true;
                    }
                    fixed |= fix_call_modes_in_expr(&mut arg.expr, all_fns, mode);
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            fixed |= fix_call_modes_in_expr(lhs, all_fns, mode);
            fixed |= fix_call_modes_in_expr(rhs, all_fns, mode);
        }
        _ => {}
    }
    fixed
}

fn build_hole_candidates(in_scope: &[(String, String, String)]) -> Vec<String> {
    let nums: Vec<&str> = in_scope
        .iter()
        .filter(|(_, _, ty)| ty == "u64" || ty == "i64")
        .map(|(n, _, _)| n.as_str())
        .collect();
    let mut cands = Vec::new();
    // Single variables first (highest priority, simplest!)
    for &v in &nums {
        cands.push(v.to_string());
    }
    // Common financial/arithmetic formulas over pairs of in-scope variables
    for i in 0..nums.len() {
        for j in 0..nums.len() {
            if i == j {
                continue;
            }
            cands.push(format!("({} * {}) / 10000", nums[i], nums[j]));
            cands.push(format!("{} + {}", nums[i], nums[j]));
            cands.push(format!("{} - {}", nums[i], nums[j]));
            cands.push(format!("{} * {}", nums[i], nums[j]));
        }
    }
    cands.push("0".into());
    cands.push("1".into());
    cands
}

fn synthesize_overflow_guard(m: &mut Module, fn_name: &str, fault: &str) -> Option<String> {
    let f = find_fn_mut(m, fn_name)?;
    if let Some(expr_part) = fault.strip_prefix("u64_overflow on ") {
        let (lhs_str, rhs_str) = if let Some((l, r)) = expr_part.split_once("+=") {
            (l.trim(), r.trim())
        } else if let Some((l, r)) = expr_part
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')')
            .split_once('+')
        {
            (l.trim(), r.trim())
        } else {
            return None;
        };

        // Check if function returns a typestate union with a `Rejected` variant
        let rejected_ts = match &f.ret_ty {
            TypeExpr::Union(alts) => alts.iter().find_map(|t| match t {
                TypeExpr::Typestate(ts, v) if v == "Rejected" => Some(ts.clone()),
                _ => None,
            }),
            _ => None,
        };

        if let Some(ts_name) = rejected_ts {
            let cond_src = format!("{} > 18446744073709551615 - {}", lhs_str, rhs_str);
            let ret_src = format!("{}.Rejected {{ reason: \"auto_overflow_guard\" }}", ts_name);
            let cond = parse_expr_str(&cond_src).ok()?;
            let ret_expr = parse_expr_str(&ret_src).ok()?;
            let guard = Stmt::If {
                cond,
                then_blk: Block {
                    stmts: vec![Stmt::Return {
                        value: Some(ret_expr),
                        span: Span::default(),
                    }],
                    tail: None,
                    span: Span::default(),
                },
                else_blk: None,
                span: Span::default(),
            };
            f.body.stmts.insert(0, guard);
            return Some(format!(
                "[Tier 1 Z3 Auto-Guard] Inserted overflow guard `if {} > u64.MAX - {} {{ return {}.Rejected ...; }}` in `fn {}`",
                lhs_str, rhs_str, ts_name, fn_name
            ));
        } else if f.ret_ty == TypeExpr::Bool {
            let cond_src = format!("{} > 18446744073709551615 - {}", lhs_str, rhs_str);
            let cond = parse_expr_str(&cond_src).ok()?;
            let guard = Stmt::If {
                cond,
                then_blk: Block {
                    stmts: vec![Stmt::Return {
                        value: Some(Expr::BoolLit(false, Span::default())),
                        span: Span::default(),
                    }],
                    tail: None,
                    span: Span::default(),
                },
                else_blk: None,
                span: Span::default(),
            };
            f.body.stmts.insert(0, guard);
            return Some(format!(
                "[Tier 1 Z3 Auto-Guard] Inserted overflow guard returning `false` in `fn {}`",
                fn_name
            ));
        } else {
            let req_src = format!("{} <= 18446744073709551615 - {}", lhs_str, rhs_str);
            let req = parse_expr_str(&req_src).ok()?;
            f.requires.push(req);
            return Some(format!(
                "[Tier 1 Z3 Auto-Spec] Added overflow-free precondition `{} <= u64.MAX - {}` to `fn {}`",
                lhs_str, rhs_str, fn_name
            ));
        }
    }

    if let Some(expr_part) = fault.strip_prefix("u64_underflow on ") {
        let (lhs_str, rhs_str) = if let Some((l, r)) = expr_part.split_once("-=") {
            (l.trim(), r.trim())
        } else if let Some((l, r)) = expr_part
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')')
            .split_once('-')
        {
            (l.trim(), r.trim())
        } else {
            return None;
        };
        let req_src = format!("{} >= {}", lhs_str, rhs_str);
        let req = parse_expr_str(&req_src).ok()?;
        f.requires.push(req);
        return Some(format!(
            "[Tier 1 Z3 Auto-Spec] Added underflow-free precondition `{} >= {}` to `fn {}`",
            lhs_str, rhs_str, fn_name
        ));
    }

    None
}
