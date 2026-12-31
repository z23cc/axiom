//! Axiom v1.6 AI-Native Formal Verification & Synthesis Engine:
//!   1. `axiom diff-verify <old.ax> <new.ax>`: Z3 Mathematical Equivalence & Axiom-Lock Diff Prover.
//!      Checks return values and traps on the original input domain for supported scalar code.
//!      Unsupported semantics and inconclusive solver results are reported as unchecked.
//!   2. `axiom synth <spec.ax>`: Spec-Driven Whole-Module Synthesis.
//!      Takes a spec-only module (`requires`/`ensures`/`test` + `?synth`/`?hole` bodies) and
//!      synthesizes a Z3-proven, test-passing implementation automatically.

use crate::acp;
use crate::ai::evidence::proof_complete;
use crate::ast::*;
use crate::autofix::auto_fix_source;
use crate::fmt;
use crate::json;
use crate::parser::parse_module;
use crate::rewrite::rewrite;
use crate::runtime::Interpreter;
use crate::smt::{FnVerification, VerifyStatus};
use crate::z3_pool;
use std::collections::{BTreeMap, BTreeSet};

mod equivalence;
pub mod strength;

// ============================================================================
// 1. Z3 Semantic Equivalence Diff Verifier (`axiom diff-verify`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffStatus {
    Equivalent,
    Divergent,
    ContractWeakened,
    Unchecked,
    OnlyInOld,
    OnlyInNew,
}

impl DiffStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            DiffStatus::Equivalent => "EQUIVALENT",
            DiffStatus::Divergent => "DIVERGENT",
            DiffStatus::ContractWeakened => "CONTRACT_WEAKENED",
            DiffStatus::Unchecked => "UNCHECKED",
            DiffStatus::OnlyInOld => "ONLY_IN_OLD",
            DiffStatus::OnlyInNew => "ONLY_IN_NEW",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FnDiffResult {
    pub fn_name: String,
    pub status: DiffStatus,
    pub contract_preserved: bool,
    pub counterexample: BTreeMap<String, String>,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct DiffVerifyReport {
    pub old_module: String,
    pub new_module: String,
    pub functions: Vec<FnDiffResult>,
    pub all_equivalent: bool,
}

/// Compare two versions of an Axiom module and mathematically verify via Z3 that every shared
/// function preserves both its contracts (Axiom Lock) AND exact input-output semantics (`∀x: old(x) == new(x)`).
pub fn diff_verify_modules(old_src: &str, new_src: &str) -> Result<DiffVerifyReport, String> {
    let old_raw =
        parse_module(old_src).map_err(|e| format!("old module parse error: {}", e.message))?;
    let new_raw =
        parse_module(new_src).map_err(|e| format!("new module parse error: {}", e.message))?;
    for (version, src) in [("old", old_src), ("new", new_src)] {
        fmt::comments(src).map_err(|e| format!("{version} module: {}", e.message))?;
    }
    Ok(diff_verify_parsed(&old_raw, &new_raw))
}

/// Compare two already-parsed Axiom modules directly with Z3 (`∀x: old(x) == new(x)` + Axiom Lock).
pub fn diff_verify_parsed(old_raw: &Module, new_raw: &Module) -> DiffVerifyReport {
    // Never normalize both inputs with the optimizer whose rewrites we are checking.
    let mut results = Vec::new();
    let old_raw_fns = functions_by_name(old_raw, &mut results);
    let new_raw_fns = functions_by_name(new_raw, &mut results);
    for (name, old_f_raw) in &old_raw_fns {
        let Some(new_f_raw) = new_raw_fns.get(name) else {
            results.push(unmatched(name, DiffStatus::OnlyInOld));
            continue;
        };
        let (before, now) = (old_f_raw.modifiers(), new_f_raw.modifiers());
        for word in before.symmetric_difference(&now) {
            let why = "only one version has this modifier";
            results.push(unchecked(&format!("{word} fn {name}"), why));
        }

        // 1. Axiom Lock: ensure no `ensures` clause from `old` was silently dropped!
        let old_ens: BTreeSet<String> = old_f_raw.ensures.iter().map(fmt::format_expr).collect();
        let new_ens: BTreeSet<String> = new_f_raw.ensures.iter().map(fmt::format_expr).collect();
        let contract_preserved = old_ens.is_subset(&new_ens);
        if !contract_preserved {
            results.push(FnDiffResult {
                fn_name: name.clone(),
                status: DiffStatus::ContractWeakened,
                contract_preserved: false,
                counterexample: BTreeMap::new(),
                detail: "new version dropped or weakened one or more `ensures` contract clauses"
                    .into(),
            });
            continue;
        }

        // Signature arity check
        if old_f_raw.params.len() != new_f_raw.params.len() {
            results.push(FnDiffResult {
                fn_name: name.clone(),
                status: DiffStatus::Divergent,
                contract_preserved: true,
                counterexample: BTreeMap::new(),
                detail: format!(
                    "parameter count changed ({} -> {})",
                    old_f_raw.params.len(),
                    new_f_raw.params.len()
                ),
            });
            continue;
        }

        results.push(FnDiffResult {
            fn_name: name.clone(),
            ..equivalence::compare(old_f_raw, new_f_raw)
        });
    }
    for name in new_raw_fns.keys() {
        if !old_raw_fns.contains_key(name) {
            results.push(unmatched(name, DiffStatus::OnlyInNew));
        }
    }
    for (from, other) in [(old_raw, new_raw), (new_raw, old_raw)] {
        let others = declarations(other);
        for item in declarations(from) {
            if !others.iter().any(|it| fmt::same_meaning(&item, it)) {
                let text = fmt::format_item(&item);
                let name = text.lines().next().unwrap_or_default();
                let name = name.trim_end_matches(['{', '}', ' ']);
                if !results.iter().any(|r| r.fn_name == name) {
                    let why = "this declaration is not the same in both versions";
                    results.push(unchecked(name, why));
                }
            }
        }
    }
    for name in old_raw.public_symbols.difference(&new_raw.public_symbols) {
        if new_raw_fns.contains_key(name) || !old_raw_fns.contains_key(name) {
            let why = "the new version does not export this name";
            results.push(unchecked(&format!("pub {name}"), why));
        }
    }
    let lines = |list: &[String]| list.iter().cloned().collect::<BTreeSet<_>>();
    for import in lines(&old_raw.imports).symmetric_difference(&lines(&new_raw.imports)) {
        let why = "only one version has this import";
        results.push(unchecked(&format!("import {import}"), why));
    }
    if old_raw.pure_modules.is_empty() != new_raw.pure_modules.is_empty() {
        results.push(unchecked("pure", "only one version is a pure module"));
    }

    let is_equivalent =
        |r: &FnDiffResult| r.status == DiffStatus::Equivalent && r.contract_preserved;
    // A new function changes nothing that the old version had, and shows nothing about it.
    let all_equivalent = results.iter().any(is_equivalent)
        && results
            .iter()
            .all(|r| r.status == DiffStatus::OnlyInNew || is_equivalent(r));

    DiffVerifyReport {
        old_module: old_raw.name.clone(),
        new_module: new_raw.name.clone(),
        functions: results,
        all_equivalent,
    }
}

/// The functions of `m`, and its methods as `Type.method` or `Trait for Type.method`. A name that
/// two functions have goes to `results`, since nobody can tell which one it means.
fn functions_by_name<'a>(
    m: &'a Module,
    results: &mut Vec<FnDiffResult>,
) -> BTreeMap<String, &'a FnDef> {
    let mut functions = BTreeMap::new();
    let mut add = |name: String, f: &'a FnDef| {
        if functions.insert(name.clone(), f).is_some() {
            results.push(unchecked(
                &name,
                "one version has two functions with this name",
            ));
        }
    };
    for item in &m.items {
        match item {
            Item::Fn(f) => add(f.name.clone(), f),
            Item::Impl(im) => {
                let owner = match im.trait_name.as_str() {
                    "" => im.target_ty.clone(),
                    name => format!("{name} for {}", im.target_ty),
                };
                for f in &im.methods {
                    add(format!("{owner}.{}", f.name), f);
                }
            }
            _ => {}
        }
    }
    functions
}

/// The items that give the functions of `m` their meaning, and the heads of its `impl` blocks.
fn declarations(m: &Module) -> Vec<Item> {
    let items = m.items.iter().filter_map(|it| match it {
        Item::Fn(_) | Item::Test(_) => None,
        Item::Impl(im) => Some(Item::Impl(ImplDef {
            methods: Vec::new(),
            ..im.clone()
        })),
        _ => Some(it.clone()),
    });
    items.collect()
}

fn unchecked(name: &str, detail: &str) -> FnDiffResult {
    FnDiffResult {
        detail: detail.into(),
        ..unmatched(name, DiffStatus::Unchecked)
    }
}

fn unmatched(name: &str, status: DiffStatus) -> FnDiffResult {
    FnDiffResult {
        fn_name: name.to_string(),
        detail: match status {
            DiffStatus::OnlyInOld => "the new version does not have this function".into(),
            _ => "the old version does not have this function".into(),
        },
        contract_preserved: status == DiffStatus::OnlyInNew,
        status,
        counterexample: BTreeMap::new(),
    }
}

fn parse_z3_get_value(out: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let cleaned = out.replace('\n', " ");
    let mut i = 0;
    let bytes = cleaned.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'(' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let ks = j;
            while j < bytes.len()
                && !bytes[j].is_ascii_whitespace()
                && bytes[j] != b')'
                && bytes[j] != b'('
            {
                j += 1;
            }
            let key = &cleaned[ks..j];
            if key.starts_with("__") {
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let vs = j;
                let mut depth = 0i32;
                while j < bytes.len() {
                    if bytes[j] == b'(' {
                        depth += 1;
                    } else if bytes[j] == b')' {
                        if depth == 0 {
                            break;
                        }
                        depth -= 1;
                    }
                    j += 1;
                }
                let val = cleaned[vs..j].trim().to_string();
                map.insert(key.to_string(), val);
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    map
}

pub fn render_diff_verify_human(rep: &DiffVerifyReport) -> String {
    let mut out = format!(
        "=== Axiom Z3 Semantic Equivalence Diff: `{}` -> `{}` ===\n",
        rep.old_module, rep.new_module
    );
    for f in &rep.functions {
        let icon = match f.status {
            DiffStatus::Equivalent => "✓",
            DiffStatus::Divergent | DiffStatus::ContractWeakened => "✗",
            DiffStatus::OnlyInOld => "✗",
            DiffStatus::Unchecked | DiffStatus::OnlyInNew => "○",
        };
        out.push_str(&format!(
            "  {} {} [{}] — {}\n",
            icon,
            f.fn_name,
            f.status.as_str(),
            f.detail
        ));
        if !f.counterexample.is_empty() {
            let pairs: Vec<String> = f
                .counterexample
                .iter()
                .map(|(k, v)| format!("{}={}", k, v))
                .collect();
            out.push_str(&format!("      Counterexample: {}\n", pairs.join(", ")));
        }
    }
    out.push_str(&format!(
        "Verdict: {}\n",
        if rep.all_equivalent {
            "✓ ALL FUNCTIONS OF THE OLD VERSION MATHEMATICALLY EQUIVALENT"
        } else {
            "✗ DIFFERENCES OR UNVERIFIED FUNCTIONS DETECTED"
        }
    ));
    out
}

pub fn render_diff_verify_json(rep: &DiffVerifyReport) -> String {
    let fns: Vec<String> = rep
        .functions
        .iter()
        .map(|f| {
            let ce: Vec<String> = f
                .counterexample
                .iter()
                .map(|(k, v)| format!("{}: {}", json::esc(k), json::esc(v)))
                .collect();
            format!(
                "{{\"fn\": {}, \"status\": {}, \"contract_preserved\": {}, \"detail\": {}, \"counterexample\": {{{}}}}}",
                json::esc(&f.fn_name),
                json::esc(f.status.as_str()),
                f.contract_preserved,
                json::esc(&f.detail),
                ce.join(", ")
            )
        })
        .collect();
    format!(
        "{{\n  \"old_module\": {},\n  \"new_module\": {},\n  \"all_equivalent\": {},\n  \"functions\": [{}]\n}}",
        json::esc(&rep.old_module),
        json::esc(&rep.new_module),
        rep.all_equivalent,
        fns.join(", ")
    )
}

// ============================================================================
// 2. Spec-Driven Whole-Module Code Synthesizer (`axiom synth`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct SynthReport {
    pub synthesized_source: String,
    pub synthesized_fns: Vec<String>,
    pub tests_passed: usize,
    pub tests_total: usize,
    pub fully_proven: bool,
    pub notes: Vec<String>,
}

fn module_proven(module: &Module, reports: &[FnVerification]) -> bool {
    let mut names = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) => Some(f.name.as_str()),
            _ => None,
        })
        .peekable();
    let proven: BTreeSet<_> = reports
        .iter()
        .filter(|r| proof_complete(r))
        .map(|r| r.fn_name.as_str())
        .collect();
    names.peek().is_some()
        && names.all(|name| proven.contains(name))
        && reports.iter().all(proof_complete)
}

/// Synthesize complete Z3-proven, test-passing function implementations from a spec-only
/// Axiom file (`requires`/`ensures`/`test` + `?synth`/`?hole` bodies).
pub fn synth_from_spec(spec_src: &str) -> Result<SynthReport, String> {
    let mut synthesized_fns = Vec::new();
    let orig_mod = parse_module(spec_src).map_err(|e| format!("parse error: {}", e.message))?;

    let fix_rep = auto_fix_source(spec_src)?;
    let mut current_src = fix_rep.fixed_source;
    let mut module =
        parse_module(&current_src).map_err(|e| format!("parse error: {}", e.message))?;
    let mut notes = fix_rep.applied_fixes;

    // Stage 2: For any remaining `?hole`/`?synth` functions, run Expanded Beam Template Synthesis!
    let hole_fn_names: Vec<String> = module
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) if fn_has_hole(f) => Some(f.name.clone()),
            _ => None,
        })
        .collect();

    for fname in &hole_fn_names {
        let Some(f_clone) = module.items.iter().find_map(|it| match it {
            Item::Fn(f) if &f.name == fname => Some(f.clone()),
            _ => None,
        }) else {
            continue;
        };
        let candidates = generate_spec_candidates(&f_clone);

        for cand_src in &candidates {
            let wrap = format!("module _c\nfn _f() -> u64 {{ {} }}\n", cand_src);
            let Ok(cm) = parse_module(&wrap) else {
                continue;
            };
            let Some(cand_expr) = cm.items.iter().find_map(|it| match it {
                Item::Fn(cf) => cf.body.tail.as_deref().cloned(),
                _ => None,
            }) else {
                continue;
            };

            let mut trial = module.clone();
            for it in &mut trial.items {
                if let Item::Fn(tf) = it {
                    if &tf.name == fname {
                        replace_first_hole_in_block(&mut tf.body, &cand_expr);
                    }
                }
            }

            // Fast Tier 0 check (ignore holes in OTHER not-yet-synthesized fns). An error anywhere
            // in the module means that nothing was proven.
            let Ok(trial_src) = rewrite(&current_src, &trial) else {
                continue;
            };
            let Ok(rep) = acp::analyze_source(&trial_src) else {
                continue;
            };
            if rep.tier0.has_errors() {
                continue;
            }

            // Fast deterministic test pruning (ignore incomplete hole faults from other fns!)
            let mut tests_ok = true;
            for it in &trial.items {
                if let Item::Test(t) = it {
                    let mut interp = Interpreter::new(&trial, 42);
                    if let Err(fault) = interp.run_test(t) {
                        if !fault.display().contains("incomplete typed hole") {
                            tests_ok = false;
                            break;
                        }
                    }
                }
            }
            if !tests_ok {
                continue;
            }

            // Z3 Tier 1 formal proof check on this function!
            let z3_ok = rep
                .tier1
                .iter()
                .find(|v| v.fn_name == *fname)
                .is_some_and(proof_complete);
            if z3_ok {
                module = trial;
                current_src = trial_src;
                notes.push(format!(
                    "Synthesized & Z3-verified `{}` = `{}`",
                    fname, cand_src
                ));
                synthesized_fns.push(fname.clone());
                break;
            }
        }
    }

    // Track functions already synthesized by Stage 1 CEGIS too
    for it in &orig_mod.items {
        if let Item::Fn(f) = it {
            if fn_has_hole(f) && !synthesized_fns.contains(&f.name) {
                let now_filled = module
                    .items
                    .iter()
                    .find_map(|mi| match mi {
                        Item::Fn(mf) if mf.name == f.name => Some(!fn_has_hole(mf)),
                        _ => None,
                    })
                    .unwrap_or(false);
                if now_filled {
                    synthesized_fns.push(f.name.clone());
                }
            }
        }
    }

    // Final full verification & test execution
    let mut tests_total = 0usize;
    let mut tests_passed = 0usize;
    for it in &module.items {
        if let Item::Test(t) = it {
            tests_total += 1;
            let mut interp = Interpreter::new(&module, 42);
            if interp.run_test(t).is_ok() {
                tests_passed += 1;
            }
        }
    }
    let final_rep = acp::analyze_source(&current_src)?;
    let fully_proven = !final_rep.tier0.has_errors()
        && final_rep.tier0.holes.is_empty()
        && tests_passed == tests_total
        && module_proven(&module, &final_rep.tier1);

    Ok(SynthReport {
        synthesized_source: current_src,
        synthesized_fns,
        tests_passed,
        tests_total,
        fully_proven,
        notes,
    })
}

fn fn_has_hole(f: &FnDef) -> bool {
    block_has_hole(&f.body)
}

fn block_has_hole(blk: &Block) -> bool {
    for s in &blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                if expr_has_hole(value) {
                    return true;
                }
            }
            Stmt::Return { value: Some(v), .. } => {
                if expr_has_hole(v) {
                    return true;
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } if expr_has_hole(cond)
                || block_has_hole(then_blk)
                || else_blk.as_ref().is_some_and(block_has_hole) =>
            {
                return true;
            }
            _ => {}
        }
    }
    blk.tail.as_deref().is_some_and(expr_has_hole)
}

fn expr_has_hole(e: &Expr) -> bool {
    match e {
        Expr::Hole { .. } => true,
        Expr::Unary { expr, .. } | Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => {
            expr_has_hole(expr)
        }
        Expr::Binary { lhs, rhs, .. } => expr_has_hole(lhs) || expr_has_hole(rhs),
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => expr_has_hole(cond) || block_has_hole(then_blk) || block_has_hole(else_blk),
        _ => false,
    }
}

fn replace_first_hole_in_block(blk: &mut Block, repl: &Expr) -> bool {
    for s in &mut blk.stmts {
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::ExprStmt { expr: value, .. } => {
                if replace_first_hole_in_expr(value, repl) {
                    return true;
                }
            }
            Stmt::Return { value: Some(v), .. } => {
                if replace_first_hole_in_expr(v, repl) {
                    return true;
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                if replace_first_hole_in_expr(cond, repl)
                    || replace_first_hole_in_block(then_blk, repl)
                    || else_blk
                        .as_mut()
                        .is_some_and(|e| replace_first_hole_in_block(e, repl))
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    if let Some(t) = &mut blk.tail {
        return replace_first_hole_in_expr(t, repl);
    }
    false
}

fn replace_first_hole_in_expr(e: &mut Expr, repl: &Expr) -> bool {
    if matches!(e, Expr::Hole { .. }) {
        *e = repl.clone();
        return true;
    }
    match e {
        Expr::Unary { expr, .. } => replace_first_hole_in_expr(expr, repl),
        Expr::Binary { lhs, rhs, .. } => {
            replace_first_hole_in_expr(lhs, repl) || replace_first_hole_in_expr(rhs, repl)
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            replace_first_hole_in_expr(cond, repl)
                || replace_first_hole_in_block(then_blk, repl)
                || replace_first_hole_in_block(else_blk, repl)
        }
        _ => false,
    }
}

fn generate_spec_candidates(f: &FnDef) -> Vec<String> {
    let mut cands = Vec::new();
    let pnames: Vec<&str> = f.params.iter().map(|p| p.name.as_str()).collect();
    match pnames.as_slice() {
        [x] => {
            cands.push((*x).to_string());
            cands.push(format!("{x} + 1"));
            cands.push(format!("if {x} > 0 {{ {x} - 1 }} else {{ 0 }}"));
            cands.push(format!("{x} * 2"));
            cands.push(format!("{x} * {x}"));
            cands.push(format!("{x} * {x} + 1"));
            cands.push(format!("({x} * ({x} + 1)) / 2"));
            cands.push(format!("({x} * ({x} - 1)) / 2"));
            cands.push(format!(
                "if {x} == 0 {{ 0 }} else {{ ({x} * ({x} - 1)) / 2 }}"
            ));
            cands.push(format!("if {x} < 65535 {{ {x} + 1 }} else {{ 1 }}"));
        }
        [a, b] => {
            cands.push(format!("{a} + {b}"));
            cands.push(format!("if {a} >= {b} {{ {a} - {b} }} else {{ 0 }}"));
            cands.push(format!(
                "if {a} >= {b} {{ {a} - {b} }} else {{ {b} - {a} }}"
            ));
            cands.push(format!("if {a} >= {b} {{ {a} }} else {{ {b} }}"));
            cands.push(format!("if {a} <= {b} {{ {a} }} else {{ {b} }}"));
            cands.push(format!("if {b} == 0 {{ 0 }} else {{ {a} / {b} }}"));
            cands.push(format!("if {b} == 0 {{ 0 }} else {{ {a} % {b} }}"));
            cands.push(format!("({a} + {b}) / 2"));
            cands.push(format!("{a} * {b}"));
            cands.push(format!("{a} * {a} + {b} * {b}"));
            cands.push(format!("{a} * 2 + {b}"));
        }
        [a, b, c] => {
            // Clamp, max3, min3, median3, FMA
            cands.push(format!(
                "if {a} < {b} {{ {b} }} else {{ if {a} > {c} {{ {c} }} else {{ {a} }} }}"
            ));
            cands.push(format!(
                "if {a} >= {b} {{ if {a} >= {c} {{ {a} }} else {{ {c} }} }} else {{ if {b} >= {c} {{ {b} }} else {{ {c} }} }}"
            ));
            cands.push(format!(
                "if {a} <= {b} {{ if {a} <= {c} {{ {a} }} else {{ {c} }} }} else {{ if {b} <= {c} {{ {b} }} else {{ {c} }} }}"
            ));
            cands.push(format!(
                "if {a} <= {b} {{ if {b} <= {c} {{ {b} }} else {{ if {a} <= {c} {{ {c} }} else {{ {a} }} }} }} else {{ if {a} <= {c} {{ {a} }} else {{ if {b} <= {c} {{ {c} }} else {{ {b} }} }} }}"
            ));
            cands.push(format!("{a} * {b} + {c}"));
            cands.push(format!("{a} + {b} + {c}"));
        }
        _ => {}
    }
    cands
}

pub fn render_synth_json(rep: &SynthReport) -> String {
    format!(
        "{{\n  \"fully_proven\": {},\n  \"synthesized_fns\": {},\n  \"tests_passed\": {},\n  \"tests_total\": {},\n  \"notes\": {},\n  \"synthesized_source\": {}\n}}",
        rep.fully_proven,
        json::str_array(&rep.synthesized_fns),
        rep.tests_passed,
        rep.tests_total,
        json::str_array(&rep.notes),
        json::esc(&rep.synthesized_source)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_proof_requires_one_complete_report_per_function() {
        let module = parse_module("module m\nfn f() -> u64 { 0 }\nfn g() -> u64 { 1 }").unwrap();
        let proven = FnVerification {
            fn_name: "f".into(),
            status: VerifyStatus::Proven,
            obligations_checked: 1,
            obligations_proven: 1,
            counterexample: None,
            note: None,
        };
        assert!(!module_proven(&module, std::slice::from_ref(&proven)));
        let mut reports = [
            proven.clone(),
            FnVerification {
                fn_name: "g".into(),
                ..proven
            },
        ];
        assert!(module_proven(&module, &reports));
        for status in [
            VerifyStatus::Unchecked,
            VerifyStatus::ProofFailed,
            VerifyStatus::FallbackSim,
        ] {
            reports[1].status = status;
            assert!(!module_proven(&module, &reports));
        }
        reports[1].status = VerifyStatus::Proven;
        reports[1].obligations_proven = 0;
        assert!(!module_proven(&module, &reports));
        reports[1].obligations_checked = 0;
        assert!(!module_proven(&module, &reports));
    }
}
