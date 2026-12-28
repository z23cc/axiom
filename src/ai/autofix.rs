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

/// Zero-Friction Auto-Repair, Anti-Hallucination Syntax Normalizer & Contract Hole Synthesizer (`axiom fix`).
///
/// Iteratively repairs:
///   0. Cross-language AI syntax hallucinations (`module x;`, `Enum::Var`, `effect { op ... }`, `-> ()`, `:=`, `elif`)
///   1. Missing `uses { ... }` effects & missing `fails { ... }` error declarations (Tier 0)
///   2. Missing `mut` / `take` call-site modifiers (Tier 0)
///   3. Incomplete typed holes `?hole` via Z3-verified SyGuS-lite candidate synthesis (Tier 1)
///   4. `u64_overflow` / `u64_underflow` failures via automatic guard / precondition synthesis (Tier 1)
///   5. Missing inductive `while` loop invariants via postcondition generalization + Z3 proof (Tier 1)
pub fn auto_fix_source(src: &str) -> Result<AutoFixReport, String> {
    let (mut cur_src, mut applied_fixes) = normalize_ai_syntax(src);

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

        // Pass D: Automatic Inductive Loop Invariant Synthesis (Postcondition Generalization + Z3 Proof!)
        if !changed {
            let fallback_fn = report
                .tier1
                .iter()
                .find(|v| {
                    v.status == VerifyStatus::FallbackSim
                        && v.note
                            .as_deref()
                            .map(|n| n.contains("loop without"))
                            .unwrap_or(false)
                })
                .map(|v| v.fn_name.clone());
            if let Some(fname) = fallback_fn {
                if let Some((new_src, desc)) = synthesize_loop_invariants(&m, &fname) {
                    applied_fixes.push(desc);
                    cur_src = new_src;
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

/// Anti-Hallucination Pre-Parse Syntax Normalizer for AI Agents.
/// Safely rewrites common Rust/Blood/Python/Go cross-language syntax slips outside strings & comments:
///   - `module name;` -> `module name`
///   - `Type::Variant` -> `Type.Variant`
///   - `op name(...)` inside `effect { ... }` -> `fn name(...)`
///   - `-> ()` -> omitted unit return
///   - `:=` -> `=`
///   - `elif ` -> `else if `
pub fn normalize_ai_syntax(src: &str) -> (String, Vec<String>) {
    let mut fixes: Vec<String> = Vec::new();
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 32);
    let mut i = 0usize;
    let mut in_effect_depth: i32 = 0;
    let mut saw_effect_kw = false;

    let mut fixed_mod_semi = false;
    let mut fixed_colons = 0usize;
    let mut fixed_op_kw = 0usize;
    let mut fixed_unit_ret = 0usize;
    let mut fixed_walrus = 0usize;
    let mut fixed_elif = 0usize;

    while i < len {
        let b = bytes[i];
        // Preserve line comments verbatim
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&src[start..i]);
            continue;
        }
        // Preserve string literals verbatim
        if b == b'"' {
            let start = i;
            i += 1;
            while i < len && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if i < len {
                i += 1;
            }
            out.push_str(&src[start..i]);
            continue;
        }

        // Track `effect Name { ... }` brace scope for `op` -> `fn`
        if b == b'{' {
            if saw_effect_kw && in_effect_depth == 0 {
                in_effect_depth = 1;
                saw_effect_kw = false;
            } else if in_effect_depth > 0 {
                in_effect_depth += 1;
            }
            out.push('{');
            i += 1;
            continue;
        }
        if b == b'}' {
            if in_effect_depth > 0 {
                in_effect_depth -= 1;
            }
            out.push('}');
            i += 1;
            continue;
        }

        // `Type::Variant` -> `Type.Variant`
        if b == b':' && i + 1 < len && bytes[i + 1] == b':' {
            out.push('.');
            i += 2;
            fixed_colons += 1;
            continue;
        }

        // `:=` -> `=`
        if b == b':' && i + 1 < len && bytes[i + 1] == b'=' {
            out.push('=');
            i += 2;
            fixed_walrus += 1;
            continue;
        }

        // `-> ()` -> ``
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'>' {
            let mut j = i + 2;
            while j < len && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j + 1 < len && bytes[j] == b'(' && bytes[j + 1] == b')' {
                i = j + 2;
                fixed_unit_ret += 1;
                continue;
            }
        }

        // Word-level checks
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &src[start..i];
            if word == "effect" {
                saw_effect_kw = true;
                out.push_str(word);
                continue;
            }
            if word == "op" && in_effect_depth == 1 {
                out.push_str("fn");
                fixed_op_kw += 1;
                continue;
            }
            if word == "elif" {
                out.push_str("else if");
                fixed_elif += 1;
                continue;
            }
            if word == "module" {
                out.push_str(word);
                // Strip trailing `;` on `module foo;` header!
                let mut j = i;
                while j < len && (bytes[j] == b' ' || bytes[j] == b'\t') {
                    j += 1;
                }
                let name_st = j;
                while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                if j > name_st {
                    let mut k = j;
                    while k < len && (bytes[k] == b' ' || bytes[k] == b'\t') {
                        k += 1;
                    }
                    if k < len && bytes[k] == b';' {
                        out.push_str(&src[i..j]);
                        i = k + 1;
                        fixed_mod_semi = true;
                        continue;
                    }
                }
                continue;
            }
            out.push_str(word);
            continue;
        }

        // Copy raw UTF-8 character safely
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    if fixed_mod_semi {
        fixes.push("[Syntax Normalizer] Removed trailing `;` after `module` declaration".into());
    }
    if fixed_colons > 0 {
        fixes.push(format!(
            "[Syntax Normalizer] Converted {} Rust-style `::` path separator(s) to Axiom `.`",
            fixed_colons
        ));
    }
    if fixed_op_kw > 0 {
        fixes.push(format!(
            "[Syntax Normalizer] Converted {} Blood-style `op` declaration(s) inside `effect` to `fn`",
            fixed_op_kw
        ));
    }
    if fixed_unit_ret > 0 {
        fixes.push(format!(
            "[Syntax Normalizer] Removed {} Rust-style `-> ()` unit return annotation(s)",
            fixed_unit_ret
        ));
    }
    if fixed_walrus > 0 {
        fixes.push(format!(
            "[Syntax Normalizer] Normalized {} `:=` assignment(s) to `=`",
            fixed_walrus
        ));
    }
    if fixed_elif > 0 {
        fixes.push(format!(
            "[Syntax Normalizer] Normalized {} `elif` branch(es) to `else if`",
            fixed_elif
        ));
    }

    (out, fixes)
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

/// Automatic Inductive Loop Invariant Inference via Dijkstra/Gries Postcondition Generalization!
/// Inspects `while i < n` + function `ensures |res| { P(res, n) }` + tail accumulator `acc`,
/// generates candidate inductive invariants `[i <= n, P(acc, i)]`, and verifies them with Z3!
fn synthesize_loop_invariants(m: &Module, fn_name: &str) -> Option<(String, String)> {
    let f = m.items.iter().find_map(|it| match it {
        Item::Fn(f) if f.name == fn_name => Some(f),
        _ => None,
    })?;
    if f.ensures.is_empty() {
        return None;
    }

    // Identify the accumulator variable (from tail expr `acc` or return stmt)
    let acc_var = match f.body.tail.as_deref() {
        Some(Expr::Var(n, _)) => n.clone(),
        _ => return None,
    };

    // Find first `while` loop without invariants
    let (loop_idx, counter_var, bound_var) =
        f.body.stmts.iter().enumerate().find_map(|(idx, s)| {
            if let Stmt::While {
                cond:
                    Expr::Binary {
                        op: BinOp::Lt,
                        lhs,
                        rhs,
                        ..
                    },
                invariants,
                ..
            } = s
            {
                if invariants.is_empty() {
                    if let (Expr::Var(c, _), Expr::Var(b, _)) = (lhs.as_ref(), rhs.as_ref()) {
                        return Some((idx, c.clone(), b.clone()));
                    }
                }
            }
            None
        })?;

    // Build candidate invariant list:
    //   1. `counter <= bound`
    //   2. Every `ensures` clause with `ensures_bind -> acc_var` and `bound_var -> counter_var`
    let mut candidate_invs = Vec::new();
    let bound_inv = Expr::Binary {
        op: BinOp::Le,
        lhs: Box::new(Expr::Var(counter_var.clone(), Span::default())),
        rhs: Box::new(Expr::Var(bound_var.clone(), Span::default())),
        span: Span::default(),
    };
    candidate_invs.push(bound_inv);

    for ens in &f.ensures {
        let mut generalized = ens.clone();
        if let Some(ref bind) = f.ensures_bind {
            subst_var_in_expr(&mut generalized, bind, &acc_var);
        }
        subst_var_in_expr(&mut generalized, &bound_var, &counter_var);
        candidate_invs.push(generalized);
    }

    let mut trial_mod = m.clone();
    if let Some(tf) = find_fn_mut(&mut trial_mod, fn_name) {
        if let Some(Stmt::While { invariants, .. }) = tf.body.stmts.get_mut(loop_idx) {
            *invariants = candidate_invs.clone();
        }
    }

    let trial_src = fmt::format_module(&trial_mod);
    let check = acp::analyze_source(&trial_src).ok()?;
    let proved = check
        .tier1
        .iter()
        .find(|v| v.fn_name == fn_name)
        .map(|v| v.status == VerifyStatus::Proven)
        .unwrap_or(false);

    if proved {
        let inv_str: Vec<String> = candidate_invs.iter().map(fmt::format_expr).collect();
        let desc = format!(
            "[Tier 1 Auto-Invariant] Inferred & Z3-proved inductive loop invariant {{ {} }} in `fn {}`",
            inv_str.join(", "),
            fn_name
        );
        Some((trial_src, desc))
    } else {
        None
    }
}

fn subst_var_in_expr(e: &mut Expr, from: &str, to: &str) {
    match e {
        Expr::Var(n, _) => {
            if n == from {
                *n = to.to_string();
            }
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. } => subst_var_in_expr(expr, from, to),
        Expr::Binary { lhs, rhs, .. } => {
            subst_var_in_expr(lhs, from, to);
            subst_var_in_expr(rhs, from, to);
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            for a in args {
                subst_var_in_expr(&mut a.expr, from, to);
            }
        }
        _ => {}
    }
}
