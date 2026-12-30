//! What a proof report shows. A tool may call something good only because of a proof, never because
//! nothing was found.

use crate::acp::FullCheckReport;
use crate::ast::*;
use crate::fmt;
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

/// The errors of Tier 0, without the warnings.
pub(crate) fn error_count(report: &FullCheckReport) -> usize {
    let diagnostics = report.tier0.diagnostics.iter();
    diagnostics.filter(|d| d.severity == "ERROR").count()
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

/// The functions of `strengthened`, which have a new precondition in `module`, that a caller is not
/// proven to call correctly.
pub(crate) fn unmet_preconditions(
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
            _ => Vec::new(),
        };
        unmet.extend(in_specification(item, strengthened));
        for body in bodies {
            let mut calls = BTreeSet::new();
            collect_block_calls(body, &mut calls);
            let mut called = strengthened.clone();
            called.retain(|name| calls.contains(&format!("fn:{name}")));
            unmet.extend(function_values(body, strengthened));
            let met = called.is_empty()
                || match item {
                    Item::Fn(f) => check_function(module, &f.name) == VerifyStatus::Proven,
                    Item::Test(test) => Interpreter::new(module, 42).run_test(test).is_ok(),
                    _ => false,
                };
            if !met {
                unmet.extend(called);
            }
        }
    }
    unmet
}

/// The functions of `names` that a contract, a loop invariant, a measure, a refinement type or the
/// message of a `fail` calls. These calls run too, and no proof shows that they are allowed.
fn in_specification(item: &Item, names: &BTreeSet<String>) -> BTreeSet<String> {
    let (specification, bodies): (String, Vec<&Block>) = match item {
        Item::Fn(f) => (fmt::format_fn_signature(f), vec![&f.body]),
        Item::Impl(im) => {
            let signatures = im.methods.iter().map(fmt::format_fn_signature);
            (
                signatures.collect(),
                im.methods.iter().map(|f| &f.body).collect(),
            )
        }
        Item::Test(test) => (String::new(), vec![&test.body]),
        Item::TypeAlias(_) => (fmt::format_item(item), Vec::new()),
        _ => return BTreeSet::new(),
    };
    let mut found = BTreeSet::new();
    let tokens = tokenize(&specification).unwrap_or_default();
    for (at, token) in tokens.iter().enumerate() {
        if at == 0 || !matches!(tokens[at - 1].kind, TokenKind::Fn | TokenKind::Dot) {
            found.extend(names_in(&token.kind, names));
        }
    }
    for body in bodies {
        let tokens = tokenize(&fmt::format_block(body, 0)).unwrap_or_default();
        // The number of open braces in the clause of a loop, from its keyword to its last brace.
        let mut clause: Option<usize> = None;
        let mut measure = false;
        let mut message = false;
        for token in &tokens {
            match token.kind {
                TokenKind::Fail => message = true,
                TokenKind::Semi => message = false,
                _ if message => found.extend(names_in(&token.kind, names)),
                _ => {}
            }
            match (&token.kind, &mut clause) {
                (TokenKind::Invariant, None) => (clause, measure) = (Some(0), false),
                (TokenKind::Ident(word), None) if word == "decreases" => {
                    (clause, measure) = (Some(0), true);
                }
                // The body of the loop starts after a measure.
                (TokenKind::LBrace, Some(0)) if measure => clause = None,
                (TokenKind::LBrace, Some(depth)) => *depth += 1,
                (TokenKind::RBrace, Some(depth)) if *depth <= 1 => clause = None,
                (TokenKind::RBrace, Some(depth)) => *depth -= 1,
                (kind, Some(_)) => found.extend(names_in(kind, names)),
                _ => {}
            }
        }
    }
    found
}

/// The functions of `names` in a token. The text of a format string has expressions.
pub(crate) fn names_in(token: &TokenKind, names: &BTreeSet<String>) -> Vec<String> {
    let (TokenKind::Ident(text) | TokenKind::Str(text)) = token else {
        return Vec::new();
    };
    let words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
    let found = words.filter(|word| names.contains(*word));
    found.map(String::from).collect()
}

/// The functions of `names` that `body` uses as a value. Nobody can tell what calls them.
fn function_values(body: &Block, names: &BTreeSet<String>) -> BTreeSet<String> {
    let text = fmt::format_block(body, 0);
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
    let clauses = |module: &Module| -> Vec<(String, usize)> {
        let functions = module.items.iter().filter_map(|item| match item {
            Item::Fn(f) => Some((f.name.clone(), f.requires.len())),
            _ => None,
        });
        functions.collect()
    };
    // A file with an error can have two functions with one name. A tool keeps their order.
    let mut old = clauses(before);
    let mut stronger = BTreeSet::new();
    for (name, now) in clauses(after) {
        if let Some(at) = old.iter().position(|(n, _)| *n == name) {
            if old.remove(at).1 < now {
                stronger.insert(name);
            }
        }
    }
    stronger
}
