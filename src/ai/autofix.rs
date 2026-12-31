use crate::acp::{self, FullCheckReport};
use crate::ai::evidence::{self, proof_complete};
use crate::ai::program::{Loaded, Program};
use crate::ast::*;
use crate::check::{Diagnostic, TypedHoleInfo};
use crate::fmt;
use crate::json;
use crate::lexer::{tokenize, TokenKind};
use crate::parser::{parse_expr_str, parse_module};
use crate::patch::{apply_patch, PatchOp, PatchOutcome};
use crate::rewrite::{rewrite, Edits};
use crate::runtime::{Interpreter, Value};
use crate::smt::VerifyStatus;
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub struct AutoFixReport {
    pub fixed_source: String,
    pub applied_fixes: Vec<String>,
    /// Repairs that no edit of the source text can express.
    pub refused: Vec<String>,
    pub fully_clean: bool,
    pub fully_proven: bool,
    pub final_check: FullCheckReport,
}

/// Zero-Friction Auto-Repair, Anti-Hallucination Syntax Normalizer & Contract Hole Synthesizer (`axiom fix`).
///
/// Iteratively repairs:
///   0. Cross-language AI syntax hallucinations (`Enum::Var`, `effect { op ... }`, `:=`, `elif`), if the source does not parse
///   1. Missing `uses { ... }` effects & missing `fails { ... }` error declarations (Tier 0)
///   2. Missing `mut` / `take` call-site modifiers (Tier 0)
///   3. Incomplete typed holes `?hole` via Z3-verified SyGuS-lite candidate synthesis (Tier 1)
///   4. `u64_overflow` / `u64_underflow` failures via automatic guard / precondition synthesis (Tier 1)
///   5. Missing inductive `while` loop invariants via postcondition generalization + Z3 proof (Tier 1)
///
/// `src` is the text of a file that imports nothing but the standard library.
pub fn auto_fix_source(src: &str) -> Result<AutoFixReport, String> {
    auto_fix(&Program::alone(), src)
}

/// `auto_fix_source` for the text `src` of the file of `program`. No other file changes.
pub fn auto_fix(program: &Program, src: &str) -> Result<AutoFixReport, String> {
    let (src, slips) = match parse_module(src) {
        Ok(_) => (src.to_string(), Vec::new()),
        Err(e) => normalize_ai_syntax(src).ok_or_else(|| {
            format!(
                "parse error at {}:{}: {}",
                e.span.line, e.span.col, e.message
            )
        })?,
    };
    let original = program.load(&src)?;
    // Functions that must keep their preconditions, since a caller does not meet a stronger one.
    let mut settled = BTreeSet::new();
    let (best, refused, fixed) = loop {
        let (best, refused) = repair_rounds(program, &src, &settled)?;
        let fixed = program.load(&best.src)?;
        let stronger = evidence::strengthened(original.whole(), fixed.whole());
        let unmet = evidence::unmet_preconditions(fixed.whole(), &stronger);
        if unmet.is_empty() {
            break (best, refused, fixed);
        }
        let known = settled.len();
        settled.extend(unmet);
        if settled.len() == known {
            return Err("two functions with one name get different preconditions".into());
        }
    };
    let final_check = best.report;
    let fully_clean = !final_check.tier0.has_errors() && final_check.tier0.holes.is_empty();
    Ok(AutoFixReport {
        fixed_source: best.src,
        applied_fixes: slips
            .into_iter()
            .chain(best.fixes.into_iter().map(|(_, fix)| fix))
            .collect(),
        refused,
        fully_clean,
        fully_proven: evidence::module_verified(&final_check) && fixed.has_own_proof(&final_check),
        final_check,
    })
}

/// A text that `fix` has reached, and what it did to get there.
struct Repaired {
    src: String,
    /// Each with the number of its round, from 1.
    fixes: Vec<(usize, String)>,
    report: FullCheckReport,
}

impl Repaired {
    /// What is still wrong, the worst first.
    fn defects(&self) -> [usize; 3] {
        let errors = evidence::error_count(&self.report);
        let blocked = self.report.tier1.iter();
        let blocked = blocked.filter(|v| v.status.blocks_codegen()).count();
        [errors, self.report.tier0.holes.len(), blocked]
    }

    /// The functions with a complete proof, and the obligations of these proofs.
    fn proofs(&self) -> (usize, usize) {
        let complete = self.report.tier1.iter().filter(|v| proof_complete(v));
        let obligations = complete.clone().map(|v| v.obligations_proven).sum();
        (complete.count(), obligations)
    }

    /// Go back to the first version of every function that is as good as the last one. A round only
    /// sees that the program got better, not which function did it. `versions` is the program
    /// `src` and what it was after each round.
    fn drop_idle_changes(
        &mut self,
        program: &Program,
        src: &str,
        versions: &[Module],
    ) -> Result<(), String> {
        let mut places = (0..versions[0].items.len())
            .flat_map(|at| (0..versions.len()).map(move |round| (at, round)))
            .collect::<Vec<_>>()
            .into_iter();
        let all = places.clone();
        while let Some((at, round)) = places.next() {
            let mut trial = parse_module(&self.src).map_err(|e| e.message)?;
            let old = &versions[round].items[at];
            let same = |module: &Module| fmt::same_meaning(&trial.items[at], &module.items[at]);
            if versions[..=round].iter().any(same) {
                continue;
            }
            trial.items[at] = old.clone();
            let Ok(text) = rewrite(src, &trial) else {
                continue;
            };
            let mut without = Repaired {
                report: program.analyze(&text)?,
                src: text,
                fixes: Vec::new(),
            };
            if without.defects() > self.defects() || without.proofs() < self.proofs() {
                continue;
            }
            let names: Vec<String> = match old {
                Item::Fn(f) => vec![format!("fn {}`", f.name)],
                Item::Impl(im) => {
                    let methods = im.methods.iter();
                    methods.map(|f| format!("fn {}`", f.name)).collect()
                }
                _ => Vec::new(),
            };
            without.fixes = std::mem::take(&mut self.fixes);
            without
                .fixes
                .retain(|(n, fix)| *n <= round || !names.iter().any(|name| fix.contains(name)));
            *self = without;
            // Another change can have been necessary only because of this one.
            places = all.clone();
        }
        Ok(())
    }
}

/// The best text of up to eight rounds, and the changes that could not be written.
fn repair_rounds(
    program: &Program,
    src: &str,
    settled: &BTreeSet<String>,
) -> Result<(Repaired, Vec<String>), String> {
    let mut best = Repaired {
        src: src.to_string(),
        fixes: Vec::new(),
        report: program.analyze(src)?,
    };
    let mut cur_src = src.to_string();
    let mut versions = vec![parse_module(src).map_err(|e| e.message)?];
    let mut fixes: Vec<(usize, String)> = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    for round in 1..=8 {
        let mut applied = Vec::new();
        let next = repair_round(program, &cur_src, &mut applied, &mut refused, settled)?;
        let Some(next) = next else {
            break;
        };
        fixes.extend(applied.into_iter().map(|fix| (round, fix)));
        cur_src = next.src;
        versions.push(parse_module(&cur_src).map_err(|e| e.message)?);
        let reached = Repaired {
            report: program.analyze(&cur_src)?,
            src: cur_src.clone(),
            fixes: fixes.clone(),
        };
        let (now, before) = (reached.defects(), best.defects());
        if now < before || (now == before && next.proven) {
            best = reached;
        }
    }
    best.drop_idle_changes(program, src, &versions)?;
    Ok((best, refused))
}

struct Round {
    src: String,
    /// The change is itself something that a proof has shown.
    proven: bool,
}

/// One round of repairs, or `None` if there is nothing that `fix` can repair.
fn repair_round(
    program: &Program,
    cur_src: &str,
    applied_fixes: &mut Vec<String>,
    refused: &mut Vec<String>,
    settled: &BTreeSet<String>,
) -> Result<Option<Round>, String> {
    let loaded = program.load(cur_src)?;
    let mut m = loaded.own().clone();
    let report = loaded.analyze();
    let mut refuse = |why: String| {
        if !refused.contains(&why) {
            refused.push(why);
        }
    };

    // Pass A: Tier 0 Auto-Repair (missing effects, missing failures, missing mut/take)
    if report.tier0.has_errors() {
        let mut next = None;
        let diagnostics = report.tier0.diagnostics.iter();
        for diag in diagnostics.filter(|diag| loaded.is_own(diag)) {
            let mut trial = m.clone();
            let Some(fix) = repair_diagnostic(&mut trial, &loaded, diag) else {
                continue;
            };
            match rewrite(cur_src, &trial) {
                Ok(text) => {
                    m = trial;
                    next = Some(text);
                    applied_fixes.push(fix);
                }
                Err(why) => refuse(format!("{fix}: {why}")),
            }
        }
        // Without a repair, the error (e.g. secret leak or double-spend) needs another design.
        return Ok(next.map(|src| Round { src, proven: false }));
    }

    // Pass B: SyGuS + Z3 CEGIS (Counterexample-Guided Inductive Synthesis) Hole Synthesis!
    // A test stops at the next hole, so the holes are filled in order.
    let own = |joined: &str| {
        let name = loaded.own_name(joined)?;
        m.items.iter().find_map(|it| match it {
            Item::Fn(f) if f.name == name => Some(f),
            _ => None,
        })
    };
    let mut holes = report.tier0.holes.iter();
    let first_hole = holes.find_map(|hole| Some((hole, own(&hole.fn_name)?)));
    // Without a postcondition every value would be as good as any other.
    let first_hole = first_hole.filter(|(_, f)| !f.ensures.is_empty());
    if let Some((hole, f)) = first_hole {
        let mut hole = hole.clone();
        let renamed = loaded.renamed_in(f);
        for (name, _, _) in &mut hole.in_scope {
            if let Some(own) = renamed.get(name) {
                name.clone_from(own);
            }
        }
        let (contract_consts, contract_preds) = extract_contract_hints(f);

        // Stage B1: Fast single-expression candidates (verified by Z3 + all module `test` blocks!)
        for cand in build_hole_candidates(&hole.in_scope, &contract_consts) {
            let Some(outcome) = fill_hole(program, cur_src, &f.name, &hole.id, &cand) else {
                continue;
            };
            if fills_hole(program, &outcome) {
                applied_fixes.push(format!(
                    "[Tier 1 SyGuS] Synthesized & Z3-proved `?{}` = `{}` in `fn {}`",
                    hole.id, cand, f.name
                ));
                return Ok(Some(Round {
                    src: outcome.patched_source,
                    proven: true,
                }));
            }
        }

        // Stage B2: Z3 CEGIS Branched Synthesis (`if g { e1 } else { e2 }` and 2-level nested `if`)!
        if let Some((src, cand_expr, ce_rounds)) = synthesize_cegis_branched_hole(
            program,
            cur_src,
            &loaded,
            f,
            &hole,
            &contract_consts,
            &contract_preds,
        ) {
            applied_fixes.push(format!(
                "[Tier 1 CEGIS] Synthesized & Z3-proved branched `?{}` = `{}` in `fn {}` ({} CEGIS round(s))",
                hole.id, cand_expr, f.name, ce_rounds
            ));
            return Ok(Some(Round { src, proven: true }));
        }
    }

    // Pass C: Tier 1 Z3 Overflow / Underflow / Div0 / Vec-OOB Guard & Precondition Auto-Synthesis!
    for failed in &report.tier1 {
        let Some(ce) = &failed.counterexample else {
            continue;
        };
        if failed.status != VerifyStatus::ProofFailed || settled.contains(&failed.fn_name) {
            continue;
        }
        let Some(name) = loaded.own_name(&failed.fn_name) else {
            continue;
        };
        let mut trial = m.clone();
        let Some(fix) = synthesize_overflow_guard(
            &mut trial,
            &loaded,
            name,
            &ce.fault,
            &ce.suggested_constraints,
        ) else {
            continue;
        };
        match rewrite(cur_src, &trial) {
            Ok(src) => {
                applied_fixes.push(fix);
                return Ok(Some(Round { src, proven: false }));
            }
            Err(why) => refuse(format!("{fix}: {why}")),
        }
    }

    // Pass D: Automatic Inductive Loop Invariant & Termination (`decreases`) Synthesis!
    let fallback_fn = report.tier1.iter().find_map(|v| {
        let note = v.note.as_deref();
        let is_loop = v.status == VerifyStatus::FallbackSim
            && note.is_some_and(|n| n.contains("loop without"));
        own(&v.fn_name).filter(|_| is_loop)
    });
    let invariants =
        fallback_fn.and_then(|f| synthesize_loop_invariants(program, cur_src, &m, &f.name));
    // Pass D2: Synthesize missing `decreases { ... }` termination measure on verified `while` loops!
    let loops = invariants.or_else(|| synthesize_missing_loop_decreases(program, cur_src, &m));
    Ok(loops.map(|(src, fix)| {
        applied_fixes.push(fix);
        Round { src, proven: true }
    }))
}

fn fill_hole(
    program: &Program,
    src: &str,
    fn_name: &str,
    hole_id: &str,
    expr_src: &str,
) -> Option<PatchOutcome> {
    let op = PatchOp::FillHole {
        fn_name: fn_name.to_string(),
        hole_id: hole_id.to_string(),
        expr_src: expr_src.to_string(),
    };
    apply_patch(program, src, &op).ok()
}

/// Whether the function itself is proven with the new expression, and the tests pass.
fn fills_hole(program: &Program, outcome: &PatchOutcome) -> bool {
    outcome.committed
        && outcome.verification.as_ref().is_some_and(proof_complete)
        && program
            .load(&outcome.patched_source)
            .is_ok_and(|loaded| module_tests_pass(loaded.whole()))
}

/// Change the function that `diag` is about, and tell what was changed. `m` is a new version of the
/// file of `loaded`, and its functions have the same parameters.
fn repair_diagnostic(m: &mut Module, loaded: &Loaded, diag: &Diagnostic) -> Option<String> {
    let mut diag = diag.clone();
    if let Some(name) = loaded.own_name(&diag.symbol) {
        diag.symbol = name.to_owned();
    }
    let f = function_at(m, &diag)?;
    match diag.code.as_str() {
        "UNDECLARED_EFFECT" => {
            let eff = loaded.source_name(&extract_quoted_effect(&diag.message)?)?;
            if f.uses.contains(&eff) {
                return None;
            }
            f.uses.push(eff.clone());
            Some(format!(
                "[Tier 0] Added missing capability `{}` to `fn {}`'s `uses {{ ... }}`",
                eff, f.name
            ))
        }
        "UNDECLARED_FAILURE" => {
            let err = loaded.source_name(&extract_quoted_failure(&diag.message)?)?;
            if f.fails.contains(&err) {
                return None;
            }
            f.fails.push(err.clone());
            Some(format!(
                "[Tier 0] Added missing error `{}` to `fn {}`'s `fails {{ ... }}`",
                err, f.name
            ))
        }
        "IMMUTABLE_MUTATION" | "MVS_IMMUTABLE_WRITE" => {
            let var_name = extract_immutable_var_name(&diag.message)?;
            let var_name = loaded.renamed_in(f).remove(&var_name).unwrap_or(var_name);
            if promote_let_to_mut_in_block(&mut f.body, &var_name) {
                return Some(format!(
                    "[Tier 0] Upgraded `let {}` to `let mut {}` in `fn {}`",
                    var_name, var_name, f.name
                ));
            }
            let mut params = f.params.iter_mut();
            let p = params.find(|p| p.name == var_name && p.mode == ParamMode::Read)?;
            p.mode = ParamMode::Mut;
            Some(format!(
                "[Tier 0] Upgraded parameter `{}` to `mut {}` in `fn {}`",
                var_name, var_name, f.name
            ))
        }
        "TYPE_MISMATCH" if diag.message.contains("f64") && diag.message.contains("u64") => {
            fix_int_lit_to_f64_in_block(&mut f.body, &f.ret_ty).then(|| {
                format!(
                    "[Tier 0 AutoFix 3.0] Promoted integer literal to `f64` float literal in `fn {}`",
                    f.name
                )
            })
        }
        "UNSUPPORTED_MAP_KEY" => {
            fix_unsupported_map_ctor_in_block(&mut f.body, &f.ret_ty).then(|| {
                format!(
                    "[Tier 0] Upgraded untyped `Map` constructor to explicit `Map<str, ...>` in `fn {}`",
                    f.name
                )
            })
        }
        "MVS_MISSING_MUT" | "AFFINE_MISSING_TAKE" => {
            let mode = if diag.code == "MVS_MISSING_MUT" {
                ParamMode::Mut
            } else {
                ParamMode::Take
            };
            fix_call_modes_in_block(&mut f.body, loaded, mode).then(|| {
                format!(
                    "[Tier 0] Inserted explicit `{}` at call site in `fn {}`",
                    mode.prefix().trim(),
                    f.name
                )
            })
        }
        _ => None,
    }
}

/// The function or method around the place of `diag`, if it is the one that `diag` names.
pub(crate) fn function_at<'a>(m: &'a mut Module, diag: &Diagnostic) -> Option<&'a mut FnDef> {
    let functions = m.items.iter_mut().flat_map(|it| match it {
        Item::Fn(f) => std::slice::from_mut(f),
        Item::Impl(im) => im.methods.as_mut_slice(),
        _ => &mut [],
    });
    let place = |f: &FnDef| (f.span.line, f.span.col);
    functions
        .filter(|f| place(f) <= (diag.line, diag.col))
        .max_by_key(|f| place(f))
        .filter(|f| diag.symbol == f.name || diag.symbol.ends_with(&format!(".{}", f.name)))
}

pub fn render_autofix_json(rep: &AutoFixReport) -> String {
    format!(
        "{{\n  \"fully_clean\": {},\n  \"fully_proven\": {},\n  \"applied_fixes\": {},\n  \"refused\": {},\n  \"fixed_source\": {},\n  \"final_check\": {}\n}}",
        rep.fully_clean,
        rep.fully_proven,
        json::str_array(&rep.applied_fixes),
        json::str_array(&rep.refused),
        json::esc(&rep.fixed_source),
        acp::render_check_json(&rep.final_check)
    )
}

/// `src` with the slips of other languages repaired, if this makes it a program:
///   - `Type::Variant` -> `Type.Variant`
///   - `op name(...)` inside `effect { ... }` -> `fn name(...)`
///   - `:=` -> `=`
///   - `elif` -> `else if`
fn normalize_ai_syntax(src: &str) -> Option<(String, Vec<String>)> {
    let tokens = tokenize(src).ok()?;
    let mut edits = Edits::of(src).ok()?;
    let [mut colons, mut ops, mut walrus, mut elifs] = [0usize; 4];
    // The number of open braces since an `effect`.
    let mut effect: Option<usize> = None;
    for (at, token) in tokens.iter().enumerate() {
        let next = tokens.get(at + 1);
        let range = token.span.start..token.span.end;
        match &token.kind {
            TokenKind::Effect => effect = Some(0),
            TokenKind::LBrace => effect = effect.map(|depth| depth + 1),
            TokenKind::RBrace => effect = effect.filter(|d| *d > 1).map(|depth| depth - 1),
            TokenKind::Ident(word) if word == "op" && effect == Some(1) => {
                if next.is_some_and(|n| matches!(n.kind, TokenKind::Ident(_))) {
                    edits.replace(range, "fn");
                    ops += 1;
                }
            }
            TokenKind::Ident(word) if word == "elif" => {
                edits.replace(range, "else if");
                elifs += 1;
            }
            // `module::name` is a path of the language, and types start with a capital letter.
            TokenKind::ColonColon
                if at > 0
                    && matches!(&tokens[at - 1].kind, TokenKind::Ident(word)
                        if word.starts_with(char::is_uppercase)) =>
            {
                edits.replace(range, ".");
                colons += 1;
            }
            TokenKind::Colon
                if next
                    .is_some_and(|n| n.kind == TokenKind::Eq && n.span.start == token.span.end) =>
            {
                edits.replace(range, "");
                walrus += 1;
            }
            _ => {}
        }
    }
    let text = edits.apply().ok()?;
    parse_module(&text).ok()?;
    let fixes = [
        (colons, "Rust-style `::` path separator(s) to Axiom `.`"),
        (
            ops,
            "Blood-style `op` declaration(s) inside `effect` to `fn`",
        ),
        (walrus, "`:=` assignment(s) to `=`"),
        (elifs, "`elif` branch(es) to `else if`"),
    ];
    let fixes = fixes.into_iter().filter(|(n, _)| *n > 0);
    let fixes = fixes.map(|(n, what)| format!("[Syntax Normalizer] Converted {n} {what}"));
    Some((text, fixes.collect()))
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

fn fix_call_modes_in_block(blk: &mut Block, loaded: &Loaded, mode: ParamMode) -> bool {
    let mut fixed = false;
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                fixed |= fix_call_modes_in_expr(value, loaded, mode);
            }
            Stmt::Return { value: Some(v), .. } => {
                fixed |= fix_call_modes_in_expr(v, loaded, mode);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                fixed |= fix_call_modes_in_expr(cond, loaded, mode);
                fixed |= fix_call_modes_in_block(then_blk, loaded, mode);
                if let Some(eb) = else_blk {
                    fixed |= fix_call_modes_in_block(eb, loaded, mode);
                }
            }
            Stmt::While { body, .. } | Stmt::ForRange { body, .. } => {
                fixed |= fix_call_modes_in_block(body, loaded, mode);
            }
            _ => {}
        }
    }
    if let Some(ref mut t) = blk.tail {
        fixed |= fix_call_modes_in_expr(t, loaded, mode);
    }
    fixed
}

fn fix_call_modes_in_expr(expr: &mut Expr, loaded: &Loaded, mode: ParamMode) -> bool {
    let mut fixed = false;
    match expr {
        Expr::Call { callee, args, .. } => {
            if let Some(target) = loaded.callee(callee) {
                for (arg, param) in args.iter_mut().zip(target.params.iter()) {
                    if param.mode == mode && arg.mode != mode {
                        arg.mode = mode;
                        fixed = true;
                    }
                    fixed |= fix_call_modes_in_expr(&mut arg.expr, loaded, mode);
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            fixed |= fix_call_modes_in_expr(lhs, loaded, mode);
            fixed |= fix_call_modes_in_expr(rhs, loaded, mode);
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

pub(crate) fn module_tests_pass(m: &Module) -> bool {
    for item in &m.items {
        if let Item::Test(t) = item {
            let mut interp = Interpreter::new(m, 42);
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
    loaded: &Loaded,
    fn_name: &str,
    hole_id: &str,
    expr_ast: &Expr,
    ce_points: &[Vec<Value>],
) -> bool {
    let fn_name = loaded.joined_name(fn_name);
    let mut m = loaded.whole().clone();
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
    program: &Program,
    cur_src: &str,
    loaded: &Loaded,
    f: &FnDef,
    hole: &TypedHoleInfo,
    contract_consts: &[i128],
    contract_preds: &[String],
) -> Option<(String, String, usize)> {
    let hole_id = hole.id.as_str();
    let nums: Vec<&str> = hole
        .in_scope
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
        let mut m2 = loaded.whole().clone();
        let name = loaded.joined_name(&f.name);
        if let Some(f2) = find_fn_mut(&mut m2, name) {
            f2.ensures.clear();
            f2.body = Block {
                stmts: Vec::new(),
                tail: Some(Box::new(Expr::IntLit(0, f.span))),
                span: f.span,
            };
        }
        let mut i2 = Interpreter::new(&m2, 42);
        let mut a = pts.clone();
        i2.call_fn(name, &mut a).is_ok()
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
                if !eval_candidate_on_points(loaded, &f.name, hole_id, &expr_ast, &ce_points) {
                    continue;
                }
                cegis_rounds += 1;
                if cegis_rounds > max_z3_probes {
                    break;
                }
                if let Some(outcome) = fill_hole(program, cur_src, &f.name, hole_id, &cand) {
                    if fills_hole(program, &outcome) {
                        return Some((outcome.patched_source, cand, cegis_rounds));
                    }
                    // Extract fresh Z3 counterexample to prune future candidates!
                    if let Some(fv) = &outcome.verification {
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
                                loaded, &f.name, hole_id, &expr_ast, &ce_points,
                            ) {
                                continue;
                            }
                            cegis_rounds += 1;
                            if cegis_rounds > max_z3_probes + 10 {
                                return None;
                            }
                            if let Some(outcome) =
                                fill_hole(program, cur_src, &f.name, hole_id, &cand)
                            {
                                if fills_hole(program, &outcome) {
                                    return Some((outcome.patched_source, cand, cegis_rounds));
                                }
                                if let Some(fv) = &outcome.verification {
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
    loaded: &Loaded,
    fn_name: &str,
    fault: &str,
    suggestions: &[String],
) -> Option<String> {
    let tables: BTreeSet<String> = m
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Table(t) => Some(t.name.clone()),
            _ => None,
        })
        .collect();
    // AutoFix 3.0 Cross-Function Contract Propagation:
    // If `caller` failed a callee's `requires { ... }`, instantiate the callee's preconditions
    // at the call site and propagate them into `caller.requires`!
    if let Some(callee_name) = fault
        .strip_prefix("callee_precondition_violated(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let function = |name: &str| {
            loaded.whole().items.iter().find_map(|it| match it {
                Item::Fn(f) if f.name == name => Some(f),
                _ => None,
            })
        };
        let callee_fn = function(callee_name)?;
        let joined = function(loaded.joined_name(fn_name))?;
        let call_args = find_first_call_args(&joined.body, callee_name);
        let caller = find_fn_mut(m, fn_name)?;
        if let Some(call_args) = call_args {
            let mut added = Vec::new();
            for req in &callee_fn.requires {
                let mut inst = req.clone();
                for (p, a) in callee_fn.params.iter().zip(call_args.iter()) {
                    subst_var_with_expr(&mut inst, &p.name, &a.expr);
                }
                if !speaks_of_params(&inst, &caller.params, &tables) {
                    continue;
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
    let (kind, code) = fault.split_once(" on ").unwrap_or((fault, ""));
    let operation = operation(code);
    // A condition at the start of the function can only speak about its parameters.
    let known = |src: String| -> Option<(Expr, String)> {
        let e = parse_expr_str(&src).ok()?;
        speaks_of_params(&e, &f.params, &tables).then_some((e, src))
    };
    match (kind, operation) {
        ("div_by_zero", Some((BinOp::Div | BinOp::Mod, _, rhs))) => {
            let (req, text) = known(format!("{rhs} != 0"))?;
            f.requires.push(req);
            Some(format!(
                "[Tier 1 Z3 Auto-Spec] Added non-zero divisor precondition `{text}` to `fn {fn_name}`"
            ))
        }
        ("vec_index_out_of_bounds", _) => {
            // Parse suggestion `"ensure 0 <= <idx> < <vec>.len() before indexing"`
            let (req, text) = suggestions.iter().find_map(|suggestion| {
                let rest = suggestion.strip_prefix("ensure 0 <= ")?;
                known(rest.split_once(" before indexing")?.0.to_string())
            })?;
            f.requires.push(req);
            Some(format!(
                "[Tier 1 Z3 Auto-Spec] Added bounds precondition `{text}` to `fn {fn_name}`"
            ))
        }
        ("u64_overflow", Some((BinOp::Add, lhs, rhs))) => {
            // Check if function returns a typestate union with a `Rejected` variant
            let rejected_ts = match &f.ret_ty {
                TypeExpr::Union(alts) => alts.iter().find_map(|t| match t {
                    TypeExpr::Typestate(ts, v) if v == "Rejected" => Some(ts.clone()),
                    _ => None,
                }),
                _ => None,
            };
            let refusal = match rejected_ts {
                Some(ts) => {
                    let src = format!("new {ts}.Rejected {{ reason: \"auto_overflow_guard\" }}");
                    Some((parse_expr_str(&src).ok()?, format!("new {ts}.Rejected ...")))
                }
                None => None,
            };
            let Some((value, shown)) = refusal else {
                let (req, text) = known(format!("{lhs} <= U64.MAX - {rhs}"))?;
                f.requires.push(req);
                return Some(format!(
                    "[Tier 1 Z3 Auto-Spec] Added overflow-free precondition `{text}` to `fn {fn_name}`"
                ));
            };
            let (cond, text) = known(format!("{lhs} > U64.MAX - {rhs}"))?;
            let guard = Stmt::If {
                cond,
                then_blk: Block {
                    stmts: vec![Stmt::Return {
                        value: Some(value),
                        span: Span::default(),
                    }],
                    tail: None,
                    span: Span::default(),
                },
                else_blk: None,
                span: Span::default(),
            };
            f.body.stmts.insert(0, guard);
            Some(format!(
                "[Tier 1 Z3 Auto-Guard] Inserted overflow guard `if {text} {{ return {shown}; }}` in `fn {fn_name}`"
            ))
        }
        ("u64_underflow", Some((BinOp::Sub, lhs, rhs))) => {
            let (req, text) = known(format!("{lhs} >= {rhs}"))?;
            f.requires.push(req);
            Some(format!(
                "[Tier 1 Z3 Auto-Spec] Added underflow-free precondition `{text}` to `fn {fn_name}`"
            ))
        }
        _ => None,
    }
}

/// The operator and the operands of the operation `code` in the text of a fault.
fn operation(code: &str) -> Option<(BinOp, String, String)> {
    let assigned = |op, sign| {
        let (target, value) = code.split_once(sign)?;
        let value = parse_expr_str(value).ok()?;
        Some((op, target.trim().to_string(), fmt::format_expr(&value)))
    };
    let assigned = assigned(BinOp::Add, " += ").or_else(|| assigned(BinOp::Sub, " -= "));
    assigned.or_else(|| match parse_expr_str(code).ok()? {
        Expr::Binary { op, lhs, rhs, .. } => {
            Some((op, fmt::format_expr(&lhs), fmt::format_expr(&rhs)))
        }
        _ => None,
    })
}

fn speaks_of_params(e: &Expr, params: &[Param], tables: &BTreeSet<String>) -> bool {
    let is_param = |name: &str| params.iter().any(|p| p.name == name);
    match e {
        Expr::IntLit(..) | Expr::FloatLit(..) | Expr::BoolLit(..) => true,
        Expr::Var(name, _) => is_param(name),
        Expr::Unary { expr, .. } | Expr::FieldAccess { expr, .. } => {
            matches!(&**expr, Expr::Var(ty, _) if matches!(ty.as_str(), "u64" | "i64"))
                || speaks_of_params(expr, params, tables)
        }
        Expr::Binary { lhs, rhs, .. } => {
            speaks_of_params(lhs, params, tables) && speaks_of_params(rhs, params, tables)
        }
        Expr::TableIndex { table, key, .. } => {
            tables.contains(table) && speaks_of_params(key, params, tables)
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => is_param(receiver) && method == "len" && args.is_empty(),
        _ => false,
    }
}

/// Automatic Inductive Loop Invariant Inference via Dijkstra/Gries Postcondition Generalization!
/// Inspects `while i < n` + function `ensures |res| { P(res, n) }` + tail accumulator `acc`,
/// generates candidate inductive invariants `[i <= n, P(acc, i)]`, and verifies them with Z3!
fn synthesize_loop_invariants(
    program: &Program,
    src: &str,
    m: &Module,
    fn_name: &str,
) -> Option<(String, String)> {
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

    let trial_src = rewrite(src, &trial_mod).ok()?;
    if program.proves(&trial_src, fn_name) {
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
fn synthesize_missing_loop_decreases(
    program: &Program,
    src: &str,
    m: &Module,
) -> Option<(String, String)> {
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
            let Ok(trial_src) = rewrite(src, &trial) else {
                continue;
            };
            if program.proves(&trial_src, &f.name) {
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
