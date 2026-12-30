//! What a proof report shows. A tool may call something good only because of a proof, never because
//! nothing was found.

use crate::acp::FullCheckReport;
use crate::ast::*;
use crate::lexer::{tokenize, TokenKind};
use crate::runtime::Interpreter;
use crate::smt::{verify_single_fn, with_concrete_types, FnVerification, VerifyStatus};
use crate::verify::effects::collect_block_calls;
use std::collections::BTreeSet;

/// Whether every obligation of this function is proven, and it has at least one.
pub(crate) fn proof_complete(report: &FnVerification) -> bool {
    report.status == VerifyStatus::Proven
        && report.obligations_checked > 0
        && report.obligations_checked == report.obligations_proven
}

pub(crate) fn proves(report: &FullCheckReport, fn_name: &str) -> bool {
    let mut reports = report.tier1.iter().filter(|r| r.fn_name == fn_name);
    reports.next().is_some_and(proof_complete)
}

/// Whether nothing blocks this module and at least one function is proven. A function without
/// obligations is no evidence for or against it.
pub(crate) fn module_verified(report: &FullCheckReport) -> bool {
    report.allows_codegen()
        && report.tier0.holes.is_empty()
        && report.tier1.iter().any(proof_complete)
}

/// The proof of `fn_name`, also of the operations and calls in a function without a contract.
pub(crate) fn check_function(module: &Module, fn_name: &str) -> VerifyStatus {
    let mut probe = module.clone();
    for item in &mut probe.items {
        if let Item::Fn(f) = item {
            if f.name == fn_name && f.requires.is_empty() && f.ensures.is_empty() {
                f.ensures.push(Expr::BoolLit(true, f.span));
            }
        }
    }
    verify_single_fn(&with_concrete_types(&probe), fn_name)
        .map_or(VerifyStatus::Unchecked, |v| v.status)
}

/// The functions of `strengthened` that a caller in `module` is not proven to call correctly. Each
/// of them has a precondition that it did not have in `before`.
pub(crate) fn unmet_preconditions(
    before: &Module,
    module: &Module,
    strengthened: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut unmet = BTreeSet::new();
    if strengthened.is_empty() {
        return unmet;
    }
    for item in &module.items {
        let bodies: Vec<&Block> = match item {
            Item::Fn(f) => vec![&f.body],
            Item::Impl(im) => im.methods.iter().map(|f| &f.body).collect(),
            Item::Test(test) => vec![&test.body],
            _ => continue,
        };
        for body in bodies {
            let mut calls = BTreeSet::new();
            collect_block_calls(body, &mut calls);
            let mut called = strengthened.clone();
            called.retain(|name| calls.contains(&format!("fn:{name}")));
            unmet.extend(function_values(body, strengthened));
            let met = called.is_empty()
                || match item {
                    Item::Fn(f) => check_function(module, &f.name) == VerifyStatus::Proven,
                    Item::Test(test) => {
                        let passes = |m| Interpreter::new(m, 42).run_test(test).is_ok();
                        !passes(before) || passes(module)
                    }
                    _ => false,
                };
            if !met {
                unmet.extend(called);
            }
        }
    }
    unmet
}

/// The functions of `names` that `body` uses as a value. Nobody can tell what calls them.
fn function_values(body: &Block, names: &BTreeSet<String>) -> BTreeSet<String> {
    let text = crate::fmt::format_block(body, 0);
    let tokens = tokenize(&text).unwrap_or_default();
    let mut values = BTreeSet::new();
    for (at, token) in tokens.iter().enumerate() {
        let TokenKind::Ident(name) = &token.kind else {
            continue;
        };
        let member = at > 0 && tokens[at - 1].kind == TokenKind::Dot;
        let call = tokens.get(at + 1).map(|t| &t.kind) == Some(&TokenKind::LParen);
        if names.contains(name) && !member && !call {
            values.insert(name.clone());
        }
    }
    values
}

/// The functions that have more `requires` clauses in `after` than in `before`.
pub(crate) fn strengthened(before: &Module, after: &Module) -> BTreeSet<String> {
    let clauses = |module: &Module, name: &str| {
        module.items.iter().find_map(|item| match item {
            Item::Fn(f) if f.name == name => Some(f.requires.len()),
            _ => None,
        })
    };
    let functions = after.items.iter().filter_map(|item| match item {
        Item::Fn(f) => Some(f),
        _ => None,
    });
    functions
        .filter(|f| clauses(before, &f.name).is_some_and(|n| n < f.requires.len()))
        .map(|f| f.name.clone())
        .collect()
}
