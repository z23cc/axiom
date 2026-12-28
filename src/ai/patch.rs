use crate::acp::{self, FullCheckReport};
use crate::ast::*;
use crate::csg::semantic_hash;
use crate::fmt;
use crate::json;
use crate::parser::{parse_block_str, parse_expr_str, parse_module};
use crate::smt::VerifyStatus;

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
}

#[derive(Debug, Clone)]
pub struct PatchOutcome {
    pub committed: bool,
    pub axioms_preserved: bool,
    pub fn_name: String,
    pub op_kind: String,
    pub patched_source: String,
    pub check_json: String,
    pub summary: String,
}

/// Apply an atomic AST-level semantic patch with Axiom Lock & transactional verification.
/// If Tier 0 fails or Tier 1 Z3 proof fails, `committed` is false (caller must not overwrite disk).
pub fn apply_transactional_patch(src: &str, op: &PatchOp) -> Result<PatchOutcome, String> {
    let orig_mod = parse_module(src).map_err(|e| {
        format!(
            "source parse error at {}:{}: {}",
            e.span.line, e.span.col, e.message
        )
    })?;
    let mut patched_mod = orig_mod.clone();

    let (fn_name, op_kind) = match op {
        PatchOp::FillHole { fn_name, .. } => (fn_name.clone(), "fill_hole".to_string()),
        PatchOp::ReplaceBody { fn_name, .. } => (fn_name.clone(), "replace_body".to_string()),
        PatchOp::AddGuard { fn_name, .. } => (fn_name.clone(), "add_guard".to_string()),
    };

    let target_fn = patched_mod
        .items
        .iter_mut()
        .find_map(|it| match it {
            Item::Fn(f) if f.name == fn_name => Some(f),
            _ => None,
        })
        .ok_or_else(|| {
            format!(
                "function '{}' not found in module '{}'",
                fn_name, orig_mod.name
            )
        })?;

    // Axiom Lock snapshot: signature + tier + uses + fails + requires + ensures MUST remain immutable!
    let spec_before = semantic_hash(&fmt::format_fn_signature(target_fn), &[]);

    match op {
        PatchOp::FillHole {
            hole_id, expr_src, ..
        } => {
            let replacement = parse_expr_str(expr_src).map_err(|e| {
                format!(
                    "patch expression parse error at {}:{}: {}",
                    e.span.line, e.span.col, e.message
                )
            })?;
            let mut counter = 0usize;
            let replaced =
                replace_hole_in_block(&mut target_fn.body, hole_id, &replacement, &mut counter);
            if !replaced {
                return Err(format!(
                    "typed hole `?{}` not found in function '{}'",
                    hole_id, fn_name
                ));
            }
        }
        PatchOp::ReplaceBody { body_src, .. } => {
            let new_body = parse_block_str(body_src).map_err(|e| {
                format!(
                    "patch body parse error at {}:{}: {}",
                    e.span.line, e.span.col, e.message
                )
            })?;
            target_fn.body = new_body;
        }
        PatchOp::AddGuard {
            cond_src,
            return_expr_src,
            ..
        } => {
            let cond = parse_expr_str(cond_src)
                .map_err(|e| format!("guard condition parse error: {}", e.message))?;
            let ret_expr = parse_expr_str(return_expr_src)
                .map_err(|e| format!("guard return expr parse error: {}", e.message))?;
            let guard_stmt = Stmt::If {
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
            target_fn.body.stmts.insert(0, guard_stmt);
        }
    }

    let spec_after = semantic_hash(&fmt::format_fn_signature(target_fn), &[]);
    let axioms_preserved = spec_before == spec_after;

    let patched_source = fmt::format_module(&patched_mod);
    let report: FullCheckReport = acp::analyze_source(&patched_source)?;
    let check_json = acp::render_check_json(&report);

    let tier0_ok = !report.tier0.has_errors();
    let tier1_failed = report
        .tier1
        .iter()
        .any(|v| v.status == VerifyStatus::ProofFailed);
    let committed = axioms_preserved && tier0_ok && !tier1_failed;

    let target_status = report
        .tier1
        .iter()
        .find(|v| v.fn_name == fn_name)
        .map(|v| v.status.badge().to_string())
        .unwrap_or_else(|| "Tier 0 Checked".into());

    let summary = if committed {
        format!(
            "COMMITTED ({}) on `{}` | Axioms Locked: true | Verification: {}",
            op_kind, fn_name, target_status
        )
    } else if !tier0_ok {
        format!(
            "ROLLED BACK ({}) on `{}` | {} Tier 0 safety error(s)",
            op_kind,
            fn_name,
            report.tier0.diagnostics.len()
        )
    } else {
        format!(
            "ROLLED BACK ({}) on `{}` | Tier 1 Z3 proof failed (see counterexample)",
            op_kind, fn_name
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
        check_json,
        summary,
    })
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

fn replace_hole_in_block(blk: &mut Block, hole_id: &str, rep: &Expr, counter: &mut usize) -> bool {
    for stmt in &mut blk.stmts {
        if replace_hole_in_stmt(stmt, hole_id, rep, counter) {
            return true;
        }
    }
    if let Some(ref mut tail) = blk.tail {
        return replace_hole_in_expr(tail, hole_id, rep, counter);
    }
    false
}

fn replace_hole_in_stmt(stmt: &mut Stmt, hole_id: &str, rep: &Expr, counter: &mut usize) -> bool {
    match stmt {
        Stmt::Let { value, .. } => replace_hole_in_expr(value, hole_id, rep, counter),
        Stmt::Assign { value, .. } => replace_hole_in_expr(value, hole_id, rep, counter),
        Stmt::Return { value: Some(v), .. } => replace_hole_in_expr(v, hole_id, rep, counter),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            replace_hole_in_expr(cond, hole_id, rep, counter)
                || replace_hole_in_block(then_blk, hole_id, rep, counter)
                || else_blk
                    .as_mut()
                    .map(|eb| replace_hole_in_block(eb, hole_id, rep, counter))
                    .unwrap_or(false)
        }
        Stmt::While { cond, body, .. } => {
            replace_hole_in_expr(cond, hole_id, rep, counter)
                || replace_hole_in_block(body, hole_id, rep, counter)
        }
        Stmt::ForRange {
            start, end, body, ..
        } => {
            replace_hole_in_expr(start, hole_id, rep, counter)
                || replace_hole_in_expr(end, hole_id, rep, counter)
                || replace_hole_in_block(body, hole_id, rep, counter)
        }
        Stmt::ExprStmt { expr, .. } => replace_hole_in_expr(expr, hole_id, rep, counter),
        _ => false,
    }
}

fn replace_hole_in_expr(expr: &mut Expr, hole_id: &str, rep: &Expr, counter: &mut usize) -> bool {
    if let Expr::Hole { name, .. } = expr {
        *counter += 1;
        let cur_id = name.clone().unwrap_or_else(|| format!("hole_{}", *counter));
        if hole_id == "*" || hole_id == cur_id {
            *expr = rep.clone();
            return true;
        }
        return false;
    }
    match expr {
        Expr::Unary { expr: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::Declassify { expr: inner, .. }
        | Expr::Sanitize { expr: inner, .. }
        | Expr::Old(inner, _) => replace_hole_in_expr(inner, hole_id, rep, counter),
        Expr::Binary { lhs, rhs, .. } => {
            replace_hole_in_expr(lhs, hole_id, rep, counter)
                || replace_hole_in_expr(rhs, hole_id, rep, counter)
        }
        Expr::TableIndex { key, .. } => replace_hole_in_expr(key, hole_id, rep, counter),
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => fields
            .iter_mut()
            .any(|(_, v)| replace_hole_in_expr(v, hole_id, rep, counter)),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => args
            .iter_mut()
            .any(|a| replace_hole_in_expr(&mut a.expr, hole_id, rep, counter)),
        Expr::TierRpc { body, .. } => replace_hole_in_block(body, hole_id, rep, counter),
        Expr::Match {
            scrutinee, arms, ..
        } => {
            replace_hole_in_expr(scrutinee, hole_id, rep, counter)
                || arms
                    .iter_mut()
                    .any(|a| replace_hole_in_expr(&mut a.body, hole_id, rep, counter))
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            replace_hole_in_expr(cond, hole_id, rep, counter)
                || replace_hole_in_block(then_blk, hole_id, rep, counter)
                || replace_hole_in_block(else_blk, hole_id, rep, counter)
        }
        _ => false,
    }
}
