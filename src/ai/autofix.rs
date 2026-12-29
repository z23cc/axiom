use crate::acp::{self, FullCheckReport};
use crate::ast::*;
use crate::fmt;
use crate::json;
use crate::parser::{parse_expr_str, parse_module};
use crate::patch::{apply_transactional_patch, PatchOp};
use crate::runtime::{Interpreter, Value};
use crate::smt::VerifyStatus;
use std::collections::BTreeSet;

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
                    "IMMUTABLE_MUTATION" | "MVS_IMMUTABLE_WRITE" => {
                        if let Some(var_name) = extract_immutable_var_name(&diag.message) {
                            if let Some(f) = find_fn_mut(&mut m, &diag.symbol) {
                                if promote_let_to_mut_in_block(&mut f.body, &var_name) {
                                    applied_fixes.push(format!(
                                        "[Tier 0] Upgraded `let {}` to `let mut {}` in `fn {}`",
                                        var_name, var_name, f.name
                                    ));
                                    changed = true;
                                } else if let Some(p) = f
                                    .params
                                    .iter_mut()
                                    .find(|p| p.name == var_name && p.mode == ParamMode::Read)
                                {
                                    p.mode = ParamMode::Mut;
                                    applied_fixes.push(format!(
                                        "[Tier 0] Upgraded parameter `{}` to `mut {}` in `fn {}`",
                                        var_name, var_name, f.name
                                    ));
                                    changed = true;
                                }
                            }
                        }
                    }
                    "TYPE_MISMATCH" => {
                        if diag.message.contains("f64") && diag.message.contains("u64") {
                            if let Some(f) = find_fn_mut(&mut m, &diag.symbol) {
                                if fix_int_lit_to_f64_in_block(&mut f.body, &f.ret_ty) {
                                    applied_fixes.push(format!(
                                        "[Tier 0 AutoFix 3.0] Promoted integer literal to `f64` float literal in `fn {}`",
                                        f.name
                                    ));
                                    changed = true;
                                }
                            }
                        }
                    }
                    "UNSUPPORTED_MAP_KEY" => {
                        if let Some(f) = find_fn_mut(&mut m, &diag.symbol) {
                            if fix_unsupported_map_ctor_in_block(&mut f.body, &f.ret_ty) {
                                applied_fixes.push(format!(
                                    "[Tier 0] Upgraded untyped `Map` constructor to explicit `Map<str, ...>` in `fn {}`",
                                    f.name
                                ));
                                changed = true;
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

        // Pass B: SyGuS + Z3 CEGIS (Counterexample-Guided Inductive Synthesis) Hole Synthesis!
        if !report.tier0.holes.is_empty() {
            let hole = report.tier0.holes[0].clone();
            let target_fn = m.items.iter().find_map(|it| match it {
                Item::Fn(f) if f.name == hole.fn_name => Some(f),
                _ => None,
            });
            let (contract_consts, contract_preds) =
                target_fn.map(extract_contract_hints).unwrap_or_default();

            // Stage B1: Fast single-expression candidates (verified by Z3 + all module `test` blocks!)
            let candidates = build_hole_candidates(&hole.in_scope, &contract_consts);
            for cand in candidates {
                if let Ok(outcome) = apply_transactional_patch(
                    &cur_src,
                    &PatchOp::FillHole {
                        fn_name: hole.fn_name.clone(),
                        hole_id: hole.id.clone(),
                        expr_src: cand.clone(),
                    },
                ) {
                    if outcome.committed
                        && outcome.check_json.contains("\"PROVEN\"")
                        && module_tests_pass(&outcome.patched_source)
                    {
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

            // Stage B2: Z3 CEGIS Branched Synthesis (`if g { e1 } else { e2 }` and 2-level nested `if`)!
            if !changed {
                if let Some(f) = target_fn {
                    if let Some((synthesized_src, cand_expr, ce_rounds)) =
                        synthesize_cegis_branched_hole(
                            &cur_src,
                            &m,
                            f,
                            &hole.id,
                            &hole.in_scope,
                            &contract_consts,
                            &contract_preds,
                        )
                    {
                        applied_fixes.push(format!(
                            "[Tier 1 CEGIS] Synthesized & Z3-proved branched `?{}` = `{}` in `fn {}` ({} CEGIS round(s))",
                            hole.id, cand_expr, hole.fn_name, ce_rounds
                        ));
                        cur_src = synthesized_src;
                        changed = true;
                    }
                }
            }
            if changed {
                continue;
            }
        }

        // Pass C: Tier 1 Z3 Overflow / Underflow / Div0 / Vec-OOB Guard & Precondition Auto-Synthesis!
        let failed_verif = report
            .tier1
            .iter()
            .find(|v| v.status == VerifyStatus::ProofFailed)
            .cloned();
        if let Some(fv) = failed_verif {
            if let Some(ref ce) = fv.counterexample {
                if let Some(fix_desc) = synthesize_overflow_guard(
                    &mut m,
                    &fv.fn_name,
                    &ce.fault,
                    &ce.suggested_constraints,
                ) {
                    applied_fixes.push(fix_desc);
                    cur_src = fmt::format_module(&m);
                    changed = true;
                }
            }
        }

        // Pass D: Automatic Inductive Loop Invariant & Termination (`decreases`) Synthesis!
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
        // Pass D2: Synthesize missing `decreases { ... }` termination measure on verified `while` loops!
        if !changed {
            if let Some((new_src, desc)) = synthesize_missing_loop_decreases(&m) {
                applied_fixes.push(desc);
                cur_src = new_src;
                changed = true;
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

fn build_hole_candidates(
    in_scope: &[(String, String, String)],
    contract_consts: &[i128],
) -> Vec<String> {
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
    for &c in contract_consts {
        cands.push(c.to_string());
        for &v in &nums {
            if c > 0 {
                cands.push(format!("{} + {}", v, c));
                cands.push(format!("{} - {}", v, c));
                cands.push(format!("{} * {}", v, c));
            }
        }
    }
    cands.push("0".into());
    cands.push("1".into());
    cands
}

fn collect_contract_hints_expr(e: &Expr, consts: &mut BTreeSet<i128>, preds: &mut Vec<String>) {
    match e {
        Expr::IntLit(v, _) => {
            if *v >= 0 && *v <= 100_000 {
                consts.insert(*v);
            }
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            collect_contract_hints_expr(lhs, consts, preds);
            collect_contract_hints_expr(rhs, consts, preds);
            if matches!(
                op,
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
            ) {
                let s = fmt::format_expr(e);
                if !s.contains("r ") && !s.contains(" r") && s != "r" && !preds.contains(&s) {
                    preds.push(s);
                }
            }
        }
        Expr::Unary { expr, .. } => collect_contract_hints_expr(expr, consts, preds),
        _ => {}
    }
}

fn extract_contract_hints(f: &FnDef) -> (Vec<i128>, Vec<String>) {
    let mut consts = BTreeSet::new();
    let mut preds = Vec::new();
    let bind_name = f.ensures_bind.as_deref().unwrap_or("");
    for req in &f.requires {
        collect_contract_hints_expr(req, &mut consts, &mut preds);
    }
    for ens in &f.ensures {
        collect_contract_hints_expr(ens, &mut consts, &mut preds);
    }
    if !bind_name.is_empty() {
        preds.retain(|p| {
            !p.split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|w| w == bind_name)
        });
    }
    (consts.into_iter().take(6).collect(), preds)
}

fn module_tests_pass(src: &str) -> bool {
    let Ok(m) = parse_module(src) else {
        return false;
    };
    for item in &m.items {
        if let Item::Test(t) = item {
            let mut interp = Interpreter::new(&m, 42);
            if let Err(fault) = interp.run_test(t) {
                // Allow unrelated functions that still contain unfilled `?hole`s during multi-hole repair!
                if !fault.display().contains("incomplete typed hole") {
                    return false;
                }
            }
        }
    }
    true
}

fn eval_candidate_on_points(
    base_mod: &Module,
    fn_name: &str,
    hole_id: &str,
    expr_ast: &Expr,
    ce_points: &[Vec<Value>],
) -> bool {
    let mut m = base_mod.clone();
    if let Some(f) = find_fn_mut(&mut m, fn_name) {
        if !replace_hole_in_block(&mut f.body, hole_id, expr_ast) {
            return false;
        }
    } else {
        return false;
    }
    // Check all counterexample points in microseconds in the deterministic interpreter!
    for args in ce_points {
        let mut interp = Interpreter::new(&m, 42);
        let mut a = args.clone();
        if interp.call_fn(fn_name, &mut a).is_err() {
            return false;
        }
    }
    // Check all `test` blocks in the module (skipping faults caused only by other unfilled holes)!
    for item in &m.items {
        if let Item::Test(t) = item {
            let mut interp = Interpreter::new(&m, 42);
            if let Err(fault) = interp.run_test(t) {
                if !fault.display().contains("incomplete typed hole") {
                    return false;
                }
            }
        }
    }
    true
}

fn replace_hole_in_expr(e: &mut Expr, hole_id: &str, repl: &Expr) -> bool {
    match e {
        Expr::Hole { name, .. } => {
            let id = name.as_deref().unwrap_or("hole");
            if id == hole_id || hole_id == "hole" || name.is_none() {
                *e = repl.clone();
                return true;
            }
            false
        }
        Expr::Binary { lhs, rhs, .. } => {
            replace_hole_in_expr(lhs, hole_id, repl) || replace_hole_in_expr(rhs, hole_id, repl)
        }
        Expr::Unary { expr, .. } => replace_hole_in_expr(expr, hole_id, repl),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            replace_hole_in_expr(cond, hole_id, repl)
                || replace_hole_in_block(then_blk, hole_id, repl)
                || replace_hole_in_block(else_blk, hole_id, repl)
        }
        _ => false,
    }
}

fn replace_hole_in_block(blk: &mut Block, hole_id: &str, repl: &Expr) -> bool {
    for s in &mut blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                if replace_hole_in_expr(value, hole_id, repl) {
                    return true;
                }
            }
            Stmt::Return { value: Some(v), .. } => {
                if replace_hole_in_expr(v, hole_id, repl) {
                    return true;
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                if replace_hole_in_expr(cond, hole_id, repl)
                    || replace_hole_in_block(then_blk, hole_id, repl)
                    || else_blk
                        .as_mut()
                        .is_some_and(|eb| replace_hole_in_block(eb, hole_id, repl))
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        return replace_hole_in_expr(t, hole_id, repl);
    }
    false
}

fn parse_z3_ce_inputs(
    f: &FnDef,
    inputs: &std::collections::BTreeMap<String, String>,
) -> Option<Vec<Value>> {
    let mut vals = Vec::with_capacity(f.params.len());
    for p in &f.params {
        let raw = inputs.get(&p.name).map(|v| v.as_str()).unwrap_or("0");
        let val = match p.ty {
            TypeExpr::U64 => Value::U64(raw.trim().parse::<u64>().unwrap_or(0)),
            TypeExpr::I64 => Value::I64(raw.trim().parse::<i64>().unwrap_or(0)),
            TypeExpr::Bool => Value::Bool(raw.trim() == "true"),
            _ => return None,
        };
        vals.push(val);
    }
    Some(vals)
}

/// True Counterexample-Guided Inductive Synthesis (CEGIS) for branched implementations:
/// Synthesizes 1-level (`if g { e1 } else { e2 }`) and 2-level (`if g1 { e1 } else { if g2 { e2 } else { e3 } }`)
/// piecewise expressions, pruning 99% of candidates in microseconds using accumulated Z3 counterexamples
/// before proving the surviving candidate with Z3!
fn synthesize_cegis_branched_hole(
    cur_src: &str,
    base_mod: &Module,
    f: &FnDef,
    hole_id: &str,
    in_scope: &[(String, String, String)],
    contract_consts: &[i128],
    contract_preds: &[String],
) -> Option<(String, String, usize)> {
    let nums: Vec<&str> = in_scope
        .iter()
        .filter(|(_, _, ty)| ty == "u64" || ty == "i64")
        .map(|(n, _, _)| n.as_str())
        .collect();
    if nums.is_empty() {
        return None;
    }

    // 1. Build prioritized guard predicates (contract predicates first!)
    let mut guards: Vec<String> = contract_preds.to_vec();
    for i in 0..nums.len() {
        for j in (i + 1)..nums.len() {
            for op in [">=", ">", "<", "<="] {
                let g = format!("{} {} {}", nums[i], op, nums[j]);
                if !guards.contains(&g) {
                    guards.push(g);
                }
            }
        }
        for &c in contract_consts.iter().take(3) {
            for op in [">=", "<", ">", "=="] {
                let g = format!("{} {} {}", nums[i], op, c);
                if !guards.contains(&g) {
                    guards.push(g);
                }
            }
        }
    }
    guards.truncate(16);

    // 2. Build compact branch leaf expressions
    let mut leaves: Vec<String> = Vec::new();
    for &v in &nums {
        leaves.push(v.to_string());
    }
    for i in 0..nums.len() {
        for j in 0..nums.len() {
            if i == j {
                continue;
            }
            leaves.push(format!("{} - {}", nums[i], nums[j]));
            leaves.push(format!("{} + {}", nums[i], nums[j]));
        }
    }
    for &c in contract_consts.iter().take(4) {
        let cs = c.to_string();
        if !leaves.contains(&cs) {
            leaves.push(cs);
        }
    }
    if !leaves.contains(&"0".to_string()) {
        leaves.push("0".to_string());
    }
    leaves.truncate(12);

    // 3. Seed CEGIS witness points (small edge values satisfying `requires`)
    let mut ce_points: Vec<Vec<Value>> = Vec::new();
    if f.params.len() == 2 && f.params.iter().all(|p| p.ty == TypeExpr::U64) {
        for (a, b) in [(0u64, 5), (5, 0), (3, 3), (10, 4), (4, 10)] {
            ce_points.push(vec![Value::U64(a), Value::U64(b)]);
        }
    } else if f.params.len() == 3 && f.params.iter().all(|p| p.ty == TypeExpr::U64) {
        for (x, lo, hi) in [
            (1u64, 5, 10),
            (7, 5, 10),
            (15, 5, 10),
            (5, 5, 10),
            (10, 5, 10),
        ] {
            ce_points.push(vec![Value::U64(x), Value::U64(lo), Value::U64(hi)]);
        }
    } else if f.params.len() == 1 && f.params[0].ty == TypeExpr::U64 {
        for x in [0u64, 1, 5, 10, 100] {
            ce_points.push(vec![Value::U64(x)]);
        }
    }
    // Filter seeds to those satisfying `requires`
    ce_points.retain(|pts| {
        if f.requires.is_empty() {
            return true;
        }
        let mut m2 = base_mod.clone();
        if let Some(f2) = find_fn_mut(&mut m2, &f.name) {
            f2.ensures.clear();
            f2.body = Block {
                stmts: Vec::new(),
                tail: Some(Box::new(Expr::IntLit(0, f.span))),
                span: f.span,
            };
        }
        let mut i2 = Interpreter::new(&m2, 42);
        let mut a = pts.clone();
        i2.call_fn(&f.name, &mut a).is_ok()
    });

    let mut cegis_rounds = 0usize;
    let max_z3_probes = 12usize;

    // 4. CEGIS Phase 1: 1-level `if g { e1 } else { e2 }`
    for g in &guards {
        for e1 in &leaves {
            for e2 in &leaves {
                if e1 == e2 {
                    continue;
                }
                let cand = format!("if {} {{ {} }} else {{ {} }}", g, e1, e2);
                let Ok(expr_ast) = parse_expr_str(&cand) else {
                    continue;
                };
                if !eval_candidate_on_points(base_mod, &f.name, hole_id, &expr_ast, &ce_points) {
                    continue;
                }
                cegis_rounds += 1;
                if cegis_rounds > max_z3_probes {
                    break;
                }
                if let Ok(outcome) = apply_transactional_patch(
                    cur_src,
                    &PatchOp::FillHole {
                        fn_name: f.name.clone(),
                        hole_id: hole_id.to_string(),
                        expr_src: cand.clone(),
                    },
                ) {
                    if outcome.committed
                        && outcome.check_json.contains("\"PROVEN\"")
                        && module_tests_pass(&outcome.patched_source)
                    {
                        return Some((outcome.patched_source, cand, cegis_rounds));
                    }
                    // Extract fresh Z3 counterexample to prune future candidates!
                    if let Ok(m_cand) = parse_module(&outcome.patched_source) {
                        let rep = acp::analyze_module(&m_cand);
                        if let Some(fv) = rep.tier1.iter().find(|v| v.fn_name == f.name) {
                            if let Some(ref ce) = fv.counterexample {
                                if let Some(pts) = parse_z3_ce_inputs(f, &ce.values) {
                                    if !ce_points.contains(&pts) {
                                        ce_points.push(pts);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 5. CEGIS Phase 2: 2-level nested `if g1 { e1 } else { if g2 { e2 } else { e3 } }` (e.g. `clamp(x, lo, hi)`)
    if nums.len() >= 2 {
        let short_leaves: Vec<&String> = leaves.iter().take(nums.len() + 2).collect();
        let short_guards: Vec<&String> = guards.iter().take(8).collect();
        for g1 in &short_guards {
            for g2 in &short_guards {
                if g1 == g2 {
                    continue;
                }
                for e1 in &short_leaves {
                    for e2 in &short_leaves {
                        if e1 == e2 {
                            continue;
                        }
                        for e3 in &short_leaves {
                            if e3 == e1 || e3 == e2 {
                                continue;
                            }
                            let cand = format!(
                                "if {} {{ {} }} else {{ if {} {{ {} }} else {{ {} }} }}",
                                g1, e1, g2, e2, e3
                            );
                            let Ok(expr_ast) = parse_expr_str(&cand) else {
                                continue;
                            };
                            if !eval_candidate_on_points(
                                base_mod, &f.name, hole_id, &expr_ast, &ce_points,
                            ) {
                                continue;
                            }
                            cegis_rounds += 1;
                            if cegis_rounds > max_z3_probes + 10 {
                                return None;
                            }
                            if let Ok(outcome) = apply_transactional_patch(
                                cur_src,
                                &PatchOp::FillHole {
                                    fn_name: f.name.clone(),
                                    hole_id: hole_id.to_string(),
                                    expr_src: cand.clone(),
                                },
                            ) {
                                if outcome.committed
                                    && outcome.check_json.contains("\"PROVEN\"")
                                    && module_tests_pass(&outcome.patched_source)
                                {
                                    return Some((outcome.patched_source, cand, cegis_rounds));
                                }
                                if let Ok(m_cand) = parse_module(&outcome.patched_source) {
                                    let rep = acp::analyze_module(&m_cand);
                                    if let Some(fv) = rep.tier1.iter().find(|v| v.fn_name == f.name)
                                    {
                                        if let Some(ref ce) = fv.counterexample {
                                            if let Some(pts) = parse_z3_ce_inputs(f, &ce.values) {
                                                if !ce_points.contains(&pts) {
                                                    ce_points.push(pts);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    None
}

fn extract_immutable_var_name(msg: &str) -> Option<String> {
    // Matches messages like:
    //   "cannot call mutating method 'v.push' on immutable Vec"
    //   "cannot assign to immutable variable 'acc'"
    //   "cannot call mutating method '.push' on Vec inside immutable 'v'"
    for part in msg.split('\'').skip(1).step_by(2) {
        if part.starts_with('.') {
            continue;
        }
        let base = part.split('.').next().unwrap_or(part);
        if !base.is_empty() && base.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Some(base.to_string());
        }
    }
    None
}

/// AutoFix 2.0: Rewrites untyped `Map.new()` / `Map.with_capacity(n)` into the declared
/// `Map<str, V>.new()` / `Map<str, V>.with_capacity(n)` when bound to a string-keyed map type.
fn fix_unsupported_map_ctor_in_block(blk: &mut Block, ret_ty: &TypeExpr) -> bool {
    let mut fixed = false;
    let rewrite_rhs = |rhs: &mut Expr, expected: Option<&TypeExpr>| -> bool {
        let Some(TypeExpr::Named(target)) = expected else {
            return false;
        };
        if !(target.starts_with("Map<str,") || target == "StrMap") {
            return false;
        }
        if let Expr::MethodCall {
            receiver, method, ..
        } = rhs
        {
            if receiver == "Map" && matches!(method.as_str(), "new" | "with_capacity") {
                *receiver = target.clone();
                return true;
            }
        }
        false
    };
    for st in &mut blk.stmts {
        match st {
            Stmt::Let { ty, value, .. } => {
                if rewrite_rhs(value, ty.as_ref()) {
                    fixed = true;
                }
            }
            Stmt::Return { value: Some(v), .. } => {
                if rewrite_rhs(v, Some(ret_ty)) {
                    fixed = true;
                }
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                fixed |= fix_unsupported_map_ctor_in_block(then_blk, ret_ty);
                if let Some(eb) = else_blk {
                    fixed |= fix_unsupported_map_ctor_in_block(eb, ret_ty);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. } => {
                fixed |= fix_unsupported_map_ctor_in_block(body, ret_ty);
            }
            _ => {}
        }
    }
    if let Some(t) = blk.tail.as_deref_mut() {
        if rewrite_rhs(t, Some(ret_ty)) {
            fixed = true;
        }
    }
    fixed
}

fn promote_let_to_mut_in_block(blk: &mut Block, target: &str) -> bool {
    let mut changed = false;
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { mutable, name, .. } if name == target && !*mutable => {
                *mutable = true;
                changed = true;
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                changed |= promote_let_to_mut_in_block(then_blk, target);
                if let Some(eb) = else_blk {
                    changed |= promote_let_to_mut_in_block(eb, target);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. } => {
                changed |= promote_let_to_mut_in_block(body, target);
            }
            _ => {}
        }
    }
    changed
}

fn synthesize_overflow_guard(
    m: &mut Module,
    fn_name: &str,
    fault: &str,
    suggestions: &[String],
) -> Option<String> {
    // AutoFix 3.0 Cross-Function Contract Propagation:
    // If `caller` failed a callee's `requires { ... }`, instantiate the callee's preconditions
    // at the call site and propagate them into `caller.requires`!
    if let Some(callee_name) = fault
        .strip_prefix("callee_precondition_violated(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let callee_fn = m.items.iter().find_map(|it| match it {
            Item::Fn(cf) if cf.name == callee_name => Some(cf.clone()),
            _ => None,
        })?;
        let caller = find_fn_mut(m, fn_name)?;
        if let Some(call_args) = find_first_call_args(&caller.body, callee_name) {
            let mut added = Vec::new();
            for req in &callee_fn.requires {
                let mut inst = req.clone();
                for (p, a) in callee_fn.params.iter().zip(call_args.iter()) {
                    subst_var_with_expr(&mut inst, &p.name, &a.expr);
                }
                let s_inst = fmt::format_expr(&inst);
                let dup = caller
                    .requires
                    .iter()
                    .any(|r| fmt::format_expr(r) == s_inst);
                if !dup {
                    caller.requires.push(inst);
                    added.push(s_inst);
                }
            }
            if !added.is_empty() {
                return Some(format!(
                    "[Tier 1 AutoFix 3.0 Contract Propagation] Propagated callee `{}` precondition(s) `{{ {} }}` into `fn {}`",
                    callee_name,
                    added.join(" && "),
                    fn_name
                ));
            }
        }
    }

    let f = find_fn_mut(m, fn_name)?;
    if let Some(expr_part) = fault.strip_prefix("div_by_zero on ") {
        let stripped = expr_part
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')');
        let rhs_str = stripped
            .rsplit_once('/')
            .or_else(|| stripped.rsplit_once('%'))
            .map(|(_, r)| r.trim())?;
        if !rhs_str.is_empty() {
            let req_src = format!("{} != 0", rhs_str);
            let req = parse_expr_str(&req_src).ok()?;
            f.requires.push(req);
            return Some(format!(
                "[Tier 1 Z3 Auto-Spec] Added non-zero divisor precondition `{}` to `fn {}`",
                req_src, fn_name
            ));
        }
    }

    if fault == "vec_index_out_of_bounds" {
        // Parse suggestion `"ensure 0 <= <idx> < <vec>.len() before indexing"`
        for suggestion in suggestions {
            if let Some(rest) = suggestion.strip_prefix("ensure 0 <= ") {
                if let Some((idx_part, tail)) = rest.split_once(" < ") {
                    if let Some((vec_len_part, _)) = tail.split_once(" before indexing") {
                        let idx_s = idx_part.trim();
                        let vl_s = vec_len_part.trim();
                        let req_src = format!("{} < {}", idx_s, vl_s);
                        let req = parse_expr_str(&req_src).ok()?;
                        f.requires.push(req);
                        return Some(format!(
                            "[Tier 1 Z3 Auto-Spec] Added bounds precondition `{}` to `fn {}`",
                            req_src, fn_name
                        ));
                    }
                }
            }
        }
    }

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

fn subst_var_with_expr(e: &mut Expr, from: &str, replacement: &Expr) {
    match e {
        Expr::Var(n, _) if n == from => {
            *e = replacement.clone();
        }
        Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. } => subst_var_with_expr(expr, from, replacement),
        Expr::Binary { lhs, rhs, .. } => {
            subst_var_with_expr(lhs, from, replacement);
            subst_var_with_expr(rhs, from, replacement);
        }
        Expr::Call { args, .. } => {
            for a in args {
                subst_var_with_expr(&mut a.expr, from, replacement);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            if receiver == from {
                if let Expr::Var(rn, _) = replacement {
                    *receiver = rn.clone();
                }
            }
            for a in args {
                subst_var_with_expr(&mut a.expr, from, replacement);
            }
        }
        _ => {}
    }
}

fn find_first_call_args_in_expr(e: &Expr, target: &str) -> Option<Vec<CallArg>> {
    match e {
        Expr::Call { callee, args, .. } if callee == target => Some(args.clone()),
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => args
            .iter()
            .find_map(|a| find_first_call_args_in_expr(&a.expr, target)),
        Expr::Binary { lhs, rhs, .. } => find_first_call_args_in_expr(lhs, target)
            .or_else(|| find_first_call_args_in_expr(rhs, target)),
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => {
            find_first_call_args_in_expr(expr, target)
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => find_first_call_args_in_expr(cond, target)
            .or_else(|| find_first_call_args(then_blk, target))
            .or_else(|| find_first_call_args(else_blk, target)),
        _ => None,
    }
}

fn find_first_call_args(blk: &Block, target: &str) -> Option<Vec<CallArg>> {
    for st in &blk.stmts {
        let found = match st {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => find_first_call_args_in_expr(value, target),
            Stmt::Return { value: Some(v), .. } => find_first_call_args_in_expr(v, target),
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => find_first_call_args_in_expr(cond, target)
                .or_else(|| find_first_call_args(then_blk, target))
                .or_else(|| {
                    else_blk
                        .as_ref()
                        .and_then(|eb| find_first_call_args(eb, target))
                }),
            Stmt::While { cond, body, .. } => find_first_call_args_in_expr(cond, target)
                .or_else(|| find_first_call_args(body, target)),
            Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Parallel { body, .. }
            | Stmt::Spawn { body, .. }
            | Stmt::Arena { body, .. } => find_first_call_args(body, target),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    blk.tail
        .as_deref()
        .and_then(|t| find_first_call_args_in_expr(t, target))
}

fn fix_int_lit_to_f64_in_block(blk: &mut Block, ret_ty: &TypeExpr) -> bool {
    let mut fixed = false;
    let promote = |e: &mut Expr| -> bool {
        if let Expr::IntLit(n, sp) = *e {
            *e = Expr::FloatLit((n as f64).to_bits(), sp);
            true
        } else {
            false
        }
    };
    for st in &mut blk.stmts {
        match st {
            Stmt::Let {
                ty: Some(TypeExpr::F64),
                value,
                ..
            } => {
                if promote(value) {
                    fixed = true;
                }
            }
            Stmt::Return { value: Some(v), .. } if *ret_ty == TypeExpr::F64 => {
                if promote(v) {
                    fixed = true;
                }
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                fixed |= fix_int_lit_to_f64_in_block(then_blk, ret_ty);
                if let Some(eb) = else_blk {
                    fixed |= fix_int_lit_to_f64_in_block(eb, ret_ty);
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ForIn { body, .. }
            | Stmt::ParFor { body, .. }
            | Stmt::Arena { body, .. } => {
                fixed |= fix_int_lit_to_f64_in_block(body, ret_ty);
            }
            _ => {}
        }
    }
    if *ret_ty == TypeExpr::F64 {
        if let Some(t) = blk.tail.as_deref_mut() {
            if promote(t) {
                fixed = true;
            }
        }
    }
    fixed
}

/// AutoFix 3.0: Synthesize missing `decreases { ... }` termination measures for `while` loops
/// that already carry invariants and verify with Z3 that termination holds!
fn synthesize_missing_loop_decreases(m: &Module) -> Option<(String, String)> {
    for item in &m.items {
        let Item::Fn(f) = item else { continue };
        for (idx, st) in f.body.stmts.iter().enumerate() {
            let Stmt::While {
                cond,
                invariants,
                decreases: None,
                ..
            } = st
            else {
                continue;
            };
            if invariants.is_empty() {
                continue;
            }
            let cand = match cond {
                Expr::Binary {
                    op: BinOp::Lt | BinOp::Le,
                    lhs,
                    rhs,
                    span,
                } => Some(Expr::Binary {
                    op: BinOp::Sub,
                    lhs: rhs.clone(),
                    rhs: lhs.clone(),
                    span: *span,
                }),
                Expr::Binary {
                    op: BinOp::Gt,
                    lhs,
                    rhs,
                    span,
                } => {
                    if matches!(rhs.as_ref(), Expr::IntLit(0, _)) {
                        Some((**lhs).clone())
                    } else {
                        Some(Expr::Binary {
                            op: BinOp::Sub,
                            lhs: lhs.clone(),
                            rhs: rhs.clone(),
                            span: *span,
                        })
                    }
                }
                _ => None,
            };
            let Some(dec_expr) = cand else { continue };
            let mut trial = m.clone();
            if let Some(tf) = find_fn_mut(&mut trial, &f.name) {
                if let Some(Stmt::While { decreases, .. }) = tf.body.stmts.get_mut(idx) {
                    *decreases = Some(dec_expr.clone());
                }
            }
            let trial_src = fmt::format_module(&trial);
            let Ok(check) = acp::analyze_source(&trial_src) else {
                continue;
            };
            let proved = check
                .tier1
                .iter()
                .find(|v| v.fn_name == f.name)
                .is_some_and(|v| v.status == VerifyStatus::Proven);
            if proved {
                let desc = format!(
                    "[Tier 1 AutoFix 3.0 Termination] Synthesized & Z3-proved `decreases {{ {} }}` in `fn {}`",
                    fmt::format_expr(&dec_expr),
                    f.name
                );
                return Some((trial_src, desc));
            }
        }
    }
    None
}
