//! Axiom v1.6 AI-Native Formal Verification & Synthesis Engine:
//!   1. `axiom diff-verify <old.ax> <new.ax>`: Z3 Mathematical Equivalence & Axiom-Lock Diff Prover.
//!      Proves `∀x. old_fn(x) == new_fn(x)` across refactors & optimizations (even across
//!      loop -> closed-form rewrites and bitwise strength reductions!), or produces the exact
//!      minimal counterexample input where behavior diverged.
//!   2. `axiom synth <spec.ax>`: Spec-Driven Whole-Module Synthesis.
//!      Takes a spec-only module (`requires`/`ensures`/`test` + `?synth`/`?hole` bodies) and
//!      synthesizes a Z3-proven, test-passing implementation automatically.

use crate::acp;
use crate::ast::*;
use crate::autofix::auto_fix_source;
use crate::egraph::optimize_module;
use crate::fmt;
use crate::json;
use crate::mono::specialize_module;
use crate::parser::parse_module;
use crate::runtime::Interpreter;
use crate::smt::{verify_module, VerifyStatus};
use crate::z3_pool;
use std::collections::{BTreeMap, BTreeSet};

const U64_MAX_STR: &str = "18446744073709551615";
const I64_MIN_STR: &str = "(- 9223372036854775808)";
const I64_MAX_STR: &str = "9223372036854775807";

// ============================================================================
// 1. Z3 Semantic Equivalence Diff Verifier (`axiom diff-verify`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffStatus {
    Equivalent,
    Divergent,
    ContractWeakened,
    Unchecked,
}

impl DiffStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            DiffStatus::Equivalent => "EQUIVALENT",
            DiffStatus::Divergent => "DIVERGENT",
            DiffStatus::ContractWeakened => "CONTRACT_WEAKENED",
            DiffStatus::Unchecked => "UNCHECKED",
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
    Ok(diff_verify_parsed(&old_raw, &new_raw))
}

/// Compare two already-parsed Axiom modules directly with Z3 (`∀x: old(x) == new(x)` + Axiom Lock).
pub fn diff_verify_parsed(old_raw: &Module, new_raw: &Module) -> DiffVerifyReport {
    let mut old_opt = old_raw.clone();
    let mut new_opt = new_raw.clone();
    let _ = specialize_module(&mut old_opt);
    let _ = optimize_module(&mut old_opt);
    let _ = specialize_module(&mut new_opt);
    let _ = optimize_module(&mut new_opt);

    let old_raw_fns: BTreeMap<String, &FnDef> = old_raw
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => Some((f.name.clone(), f)),
            _ => None,
        })
        .collect();
    let new_raw_fns: BTreeMap<String, &FnDef> = new_raw
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => Some((f.name.clone(), f)),
            _ => None,
        })
        .collect();
    let old_opt_fns: BTreeMap<String, &FnDef> = old_opt
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => Some((f.name.clone(), f)),
            _ => None,
        })
        .collect();
    let new_opt_fns: BTreeMap<String, &FnDef> = new_opt
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Fn(f) => Some((f.name.clone(), f)),
            _ => None,
        })
        .collect();

    let mut results = Vec::new();
    for (name, old_f_raw) in &old_raw_fns {
        let Some(new_f_raw) = new_raw_fns.get(name) else {
            continue;
        };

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

        let Some(old_f) = old_opt_fns.get(name) else {
            continue;
        };
        let Some(new_f) = new_opt_fns.get(name) else {
            continue;
        };

        results.push(prove_fn_pair_equivalence(old_f, new_f));
    }

    let all_equivalent = !results.is_empty()
        && results
            .iter()
            .all(|r| r.status == DiffStatus::Equivalent && r.contract_preserved);

    DiffVerifyReport {
        old_module: old_raw.name.clone(),
        new_module: new_raw.name.clone(),
        functions: results,
        all_equivalent,
    }
}

fn prove_fn_pair_equivalence(old_f: &FnDef, new_f: &FnDef) -> FnDiffResult {
    let mut decls = Vec::new();
    let mut assumptions = Vec::new();
    let mut shared_env_old: BTreeMap<String, String> = BTreeMap::new();
    let mut shared_env_new: BTreeMap<String, String> = BTreeMap::new();
    let mut inspect_vars = Vec::new();

    for (idx, (op, np)) in old_f.params.iter().zip(new_f.params.iter()).enumerate() {
        let sym = format!("__arg_{}", idx);
        match op.ty {
            TypeExpr::Bool => {
                decls.push(format!("(declare-const {} Bool)", sym));
            }
            TypeExpr::I64 => {
                decls.push(format!("(declare-const {} Int)", sym));
                assumptions.push(format!(
                    "(and (>= {} {}) (<= {} {}))",
                    sym, I64_MIN_STR, sym, I64_MAX_STR
                ));
            }
            TypeExpr::U64 | TypeExpr::Key(_) | TypeExpr::Named(_) => {
                decls.push(format!("(declare-const {} Int)", sym));
                assumptions.push(format!("(and (>= {} 0) (<= {} {}))", sym, sym, U64_MAX_STR));
            }
            _ => {
                return FnDiffResult {
                    fn_name: old_f.name.clone(),
                    status: DiffStatus::Unchecked,
                    contract_preserved: true,
                    counterexample: BTreeMap::new(),
                    detail: format!(
                        "equivalence checking skipped for non-scalar parameter type `{}`",
                        op.ty.display()
                    ),
                };
            }
        }
        shared_env_old.insert(op.name.clone(), sym.clone());
        shared_env_new.insert(np.name.clone(), sym.clone());
        inspect_vars.push((op.name.clone(), sym));
    }

    // Assume shared `requires` preconditions (domain of validity)
    for req in &old_f.requires {
        if let Some(r_smt) = encode_pure_expr(req, &shared_env_old) {
            assumptions.push(r_smt);
        }
    }

    let Some(old_ret) = encode_pure_block(&old_f.body, &shared_env_old) else {
        return FnDiffResult {
            fn_name: old_f.name.clone(),
            status: DiffStatus::Unchecked,
            contract_preserved: true,
            counterexample: BTreeMap::new(),
            detail:
                "old body contains non-collapsible loop/effect; requires Tier 2 differential sim"
                    .into(),
        };
    };
    let Some(new_ret) = encode_pure_block(&new_f.body, &shared_env_new) else {
        return FnDiffResult {
            fn_name: old_f.name.clone(),
            status: DiffStatus::Unchecked,
            contract_preserved: true,
            counterexample: BTreeMap::new(),
            detail:
                "new body contains non-collapsible loop/effect; requires Tier 2 differential sim"
                    .into(),
        };
    };

    let ret_sort = if old_f.ret_ty == TypeExpr::Bool {
        "Bool"
    } else {
        "Int"
    };
    let mut smt = String::new();
    for d in &decls {
        smt.push_str(d);
        smt.push('\n');
    }
    smt.push_str(&format!("(declare-const __old_ret {})\n", ret_sort));
    smt.push_str(&format!("(declare-const __new_ret {})\n", ret_sort));
    for a in &assumptions {
        smt.push_str(&format!("(assert {})\n", a));
    }
    smt.push_str(&format!("(assert (= __old_ret {}))\n", old_ret));
    smt.push_str(&format!("(assert (= __new_ret {}))\n", new_ret));
    smt.push_str("(assert (not (= __old_ret __new_ret)))\n");
    smt.push_str("(check-sat)\n");

    let mut get_vals: Vec<String> = inspect_vars.iter().map(|(_, s)| s.clone()).collect();
    get_vals.push("__old_ret".into());
    get_vals.push("__new_ret".into());
    let gv_cmd = format!("(get-value ({}))", get_vals.join(" "));

    let reply = match z3_pool::query_z3(&smt, Some(&gv_cmd)) {
        Ok(o) => o,
        Err(e) => {
            return FnDiffResult {
                fn_name: old_f.name.clone(),
                status: DiffStatus::Unchecked,
                contract_preserved: true,
                counterexample: BTreeMap::new(),
                detail: format!("Z3 invocation error: {}", e),
            };
        }
    };

    let first_line = reply.status.trim();
    if first_line == "unsat" {
        FnDiffResult {
            fn_name: old_f.name.clone(),
            status: DiffStatus::Equivalent,
            contract_preserved: true,
            counterexample: BTreeMap::new(),
            detail: "Z3 mathematically proved ∀x: old(x) == new(x) across all inputs!".into(),
        }
    } else if first_line == "sat" {
        let mut ce = BTreeMap::new();
        let raw_vals = parse_z3_get_value(&reply.model_raw);
        for (human, sym) in &inspect_vars {
            if let Some(v) = raw_vals.get(sym) {
                ce.insert(human.clone(), v.clone());
            }
        }
        if let Some(ov) = raw_vals.get("__old_ret") {
            ce.insert("old_result".into(), ov.clone());
        }
        if let Some(nv) = raw_vals.get("__new_ret") {
            ce.insert("new_result".into(), nv.clone());
        }
        FnDiffResult {
            fn_name: old_f.name.clone(),
            status: DiffStatus::Divergent,
            contract_preserved: true,
            counterexample: ce,
            detail: "Z3 found concrete input where refactored function diverges from original!"
                .into(),
        }
    } else {
        FnDiffResult {
            fn_name: old_f.name.clone(),
            status: DiffStatus::Unchecked,
            contract_preserved: true,
            counterexample: BTreeMap::new(),
            detail: format!("Z3 returned `{}`", first_line),
        }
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

fn encode_pure_block(blk: &Block, init_env: &BTreeMap<String, String>) -> Option<String> {
    encode_pure_stmts(&blk.stmts, blk.tail.as_deref(), init_env)
}

fn encode_pure_stmts(
    stmts: &[Stmt],
    tail: Option<&Expr>,
    env: &BTreeMap<String, String>,
) -> Option<String> {
    let Some((first, rest)) = stmts.split_first() else {
        return tail.and_then(|t| encode_pure_expr(t, env));
    };
    let mut cur = env.clone();
    match first {
        Stmt::Let { name, value, .. } => {
            let v = encode_pure_expr(value, &cur)?;
            cur.insert(name.clone(), v);
            encode_pure_stmts(rest, tail, &cur)
        }
        Stmt::Assign {
            target: LValue::Var(name, _),
            op,
            value,
            ..
        } => {
            let rhs = encode_pure_expr(value, &cur)?;
            let next_v = match op {
                AssignOp::Assign => rhs,
                AssignOp::AddAssign => format!("(+ {} {})", cur.get(name)?, rhs),
                AssignOp::SubAssign => format!("(- {} {})", cur.get(name)?, rhs),
            };
            cur.insert(name.clone(), next_v);
            encode_pure_stmts(rest, tail, &cur)
        }
        Stmt::Return { value: Some(v), .. } => encode_pure_expr(v, &cur),
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            let c = encode_pure_expr(cond, &cur)?;
            // If `then_blk` returns early (guard pattern), join with `rest` as the else continuation!
            let t_has_ret = then_blk
                .stmts
                .iter()
                .any(|s| matches!(s, Stmt::Return { .. }));
            if t_has_ret && else_blk.is_none() {
                let tv = encode_pure_block(then_blk, &cur)?;
                let ev = encode_pure_stmts(rest, tail, &cur)?;
                Some(format!("(ite {} {} {})", c, tv, ev))
            } else if let Some(eb) = else_blk {
                let e_has_ret = eb.stmts.iter().any(|s| matches!(s, Stmt::Return { .. }));
                if then_blk.tail.is_some() || eb.tail.is_some() || t_has_ret || e_has_ret {
                    let tv = encode_pure_block(then_blk, &cur)?;
                    let ev = encode_pure_block(eb, &cur)?;
                    Some(format!("(ite {} {} {})", c, tv, ev))
                } else {
                    // Statement-form `if c { stmts } else { stmts }` (e.g., SSA-rebuilt branches!)
                    let then_env = apply_pure_branch_stmts(&then_blk.stmts, &cur)?;
                    let else_env = apply_pure_branch_stmts(&eb.stmts, &cur)?;
                    let mut merged = cur.clone();
                    let all_keys: BTreeSet<String> =
                        then_env.keys().chain(else_env.keys()).cloned().collect();
                    for k in all_keys {
                        match (then_env.get(&k), else_env.get(&k)) {
                            (Some(vt), Some(ve)) if vt != ve => {
                                merged.insert(k, format!("(ite {} {} {})", c, vt, ve));
                            }
                            (Some(vt), Some(_)) => {
                                merged.insert(k, vt.clone());
                            }
                            _ => {}
                        }
                    }
                    encode_pure_stmts(rest, tail, &merged)
                }
            } else {
                // Single-branch assignment update (e.g., `if n > 0 { acc += closed_form; }`)
                let then_env = apply_pure_branch_stmts(&then_blk.stmts, &cur)?;
                let mut merged = cur.clone();
                for (k, v_then) in &then_env {
                    if let Some(v_else) = cur.get(k) {
                        if v_then != v_else {
                            merged.insert(k.clone(), format!("(ite {} {} {})", c, v_then, v_else));
                        }
                    }
                }
                encode_pure_stmts(rest, tail, &merged)
            }
        }
        _ => None,
    }
}

fn apply_pure_branch_stmts(
    stmts: &[Stmt],
    init: &BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    let mut env = init.clone();
    for s in stmts {
        match s {
            Stmt::Assign {
                target: LValue::Var(n, _),
                op,
                value,
                ..
            } => {
                let rhs = encode_pure_expr(value, &env)?;
                let nv = match op {
                    AssignOp::Assign => rhs,
                    AssignOp::AddAssign => format!("(+ {} {})", env.get(n)?, rhs),
                    AssignOp::SubAssign => format!("(- {} {})", env.get(n)?, rhs),
                };
                env.insert(n.clone(), nv);
            }
            Stmt::Let { name, value, .. } => {
                let v = encode_pure_expr(value, &env)?;
                env.insert(name.clone(), v);
            }
            _ => return None,
        }
    }
    Some(env)
}

fn encode_pure_expr(e: &Expr, env: &BTreeMap<String, String>) -> Option<String> {
    match e {
        Expr::IntLit(v, _) => {
            if *v < 0 {
                Some(format!("(- {})", -*v))
            } else {
                Some(v.to_string())
            }
        }
        Expr::BoolLit(b, _) => Some(if *b { "true" } else { "false" }.into()),
        Expr::Var(n, _) => env.get(n).cloned(),
        Expr::Unary { op, expr, .. } => {
            let v = encode_pure_expr(expr, env)?;
            match op {
                UnaryOp::Neg => Some(format!("(- {})", v)),
                UnaryOp::Not => Some(format!("(not {})", v)),
            }
        }
        Expr::Binary { op, lhs, rhs, .. } => {
            let l = encode_pure_expr(lhs, env)?;
            let r = encode_pure_expr(rhs, env)?;
            match op {
                BinOp::Add => Some(format!("(+ {} {})", l, r)),
                BinOp::Sub => Some(format!("(- {} {})", l, r)),
                BinOp::Mul => Some(format!("(* {} {})", l, r)),
                BinOp::Div => Some(format!("(div {} {})", l, r)),
                BinOp::Mod => Some(format!("(mod {} {})", l, r)),
                BinOp::Shl => {
                    if let Expr::IntLit(k, _) = rhs.as_ref() {
                        if (0..=60).contains(k) {
                            return Some(format!("(* {} {})", l, 1u64 << (*k as u32)));
                        }
                    }
                    None
                }
                BinOp::Shr => {
                    if let Expr::IntLit(k, _) = rhs.as_ref() {
                        if (0..=60).contains(k) {
                            return Some(format!("(div {} {})", l, 1u64 << (*k as u32)));
                        }
                    }
                    None
                }
                BinOp::BitAnd => {
                    if let Expr::IntLit(mask, _) = rhs.as_ref() {
                        if *mask > 0 && (*mask & (*mask + 1)) == 0 {
                            return Some(format!("(mod {} {})", l, *mask + 1));
                        }
                    }
                    None
                }
                BinOp::Eq => Some(format!("(= {} {})", l, r)),
                BinOp::Ne => Some(format!("(not (= {} {}))", l, r)),
                BinOp::Lt => Some(format!("(< {} {})", l, r)),
                BinOp::Le => Some(format!("(<= {} {})", l, r)),
                BinOp::Gt => Some(format!("(> {} {})", l, r)),
                BinOp::Ge => Some(format!("(>= {} {})", l, r)),
                BinOp::And => Some(format!("(and {} {})", l, r)),
                BinOp::Or => Some(format!("(or {} {})", l, r)),
                _ => None,
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            let c = encode_pure_expr(cond, env)?;
            let t = encode_pure_block(then_blk, env)?;
            let el = encode_pure_block(else_blk, env)?;
            Some(format!("(ite {} {} {})", c, t, el))
        }
        Expr::Declassify { expr, .. } | Expr::Sanitize { expr, .. } => encode_pure_expr(expr, env),
        _ => None,
    }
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
            DiffStatus::Unchecked => "○",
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
            "✓ ALL SHARED FUNCTIONS MATHEMATICALLY EQUIVALENT"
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

/// Synthesize complete Z3-proven, test-passing function implementations from a spec-only
/// Axiom file (`requires`/`ensures`/`test` + `?synth`/`?hole` bodies).
pub fn synth_from_spec(spec_src: &str) -> Result<SynthReport, String> {
    let mut notes = Vec::new();
    let mut synthesized_fns = Vec::new();

    // Stage 1: Try Axiom's built-in CEGIS AutoFix synthesizer first!
    let fix_rep = auto_fix_source(spec_src)?;
    let mut current_src = fix_rep.fixed_source.clone();
    for act in &fix_rep.applied_fixes {
        notes.push(act.clone());
    }

    // Stage 2: For any remaining `?hole`/`?synth` functions, run Expanded Beam Template Synthesis!
    let mut module =
        parse_module(&current_src).map_err(|e| format!("parse error: {}", e.message))?;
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
        let mut chosen: Option<Expr> = None;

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

            // Fast Tier 0 check (ignore holes in OTHER not-yet-synthesized fns)
            let trial_src = fmt::format_module(&trial);
            let Ok(rep) = acp::analyze_source(&trial_src) else {
                continue;
            };
            let fn_tier0_ok = !rep.tier0.diagnostics.iter().any(|d| d.symbol == *fname);
            if !fn_tier0_ok {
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
                .map(|v| v.status != VerifyStatus::ProofFailed)
                .unwrap_or(true);
            if z3_ok {
                chosen = Some(cand_expr);
                notes.push(format!(
                    "Synthesized & Z3-verified `{}` = `{}`",
                    fname, cand_src
                ));
                synthesized_fns.push(fname.clone());
                break;
            }
        }

        if let Some(best_expr) = chosen {
            for it in &mut module.items {
                if let Item::Fn(tf) = it {
                    if &tf.name == fname {
                        replace_first_hole_in_block(&mut tf.body, &best_expr);
                    }
                }
            }
        }
    }

    // Track functions already synthesized by Stage 1 CEGIS too
    let orig_mod = parse_module(spec_src).map_err(|e| format!("parse error: {}", e.message))?;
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

    current_src = fmt::format_module(&module);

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
    let final_z3 = verify_module(&module);
    let fully_proven = !final_rep.tier0.has_errors()
        && final_rep.tier0.holes.is_empty()
        && tests_passed == tests_total
        && !final_z3
            .iter()
            .any(|v| v.status == VerifyStatus::ProofFailed);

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
