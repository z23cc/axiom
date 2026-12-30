//! What a proof report shows. A tool may call something good only because of a proof, never because
//! nothing was found.

use crate::acp::FullCheckReport;
use crate::ast::*;
use crate::fmt;
use crate::lexer::{tokenize, Token, TokenKind};
use crate::parser::parse_expr_str;
use crate::runtime::Interpreter;
use crate::smt::{verify_single_fn, with_concrete_types, FnVerification, VerifyStatus};
use crate::verify::effects::collect_block_calls;
use std::collections::BTreeSet;

/// Whether a program can use `name` for a function, a type or a field.
pub(crate) fn is_valid_ident(name: &str) -> bool {
    // The lexer does not know these words.
    let special = [
        "type",
        "trait",
        "impl",
        "pub",
        "priv",
        "self",
        "Self",
        "u8",
        "u16",
        "u32",
        "u64",
        "i32",
        "i64",
        "f32",
        "f64",
        "bool",
        "str",
        "unit",
        "Ptr",
        "Key",
        "Secret",
        "Tainted",
        "comptime",
        "decreases",
    ];
    let tokens = tokenize(name).unwrap_or_default();
    let word = matches!(tokens.as_slice(), [Token { kind: TokenKind::Ident(word), .. }, end]
        if word == name && end.kind == TokenKind::Eof);
    word && !special.contains(&name)
}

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
        let bodies: Vec<(&Block, &[Param])> = match item {
            Item::Fn(f) => vec![(&f.body, &f.params)],
            Item::Impl(im) => {
                let methods = im.methods.iter();
                methods.map(|f| (&f.body, f.params.as_slice())).collect()
            }
            Item::Test(test) => vec![(&test.body, &[])],
            _ => Vec::new(),
        };
        unmet.extend(in_specification(item, strengthened));
        for (body, params) in bodies {
            let mut calls = BTreeSet::new();
            collect_block_calls(body, &mut calls);
            let mut called = strengthened.clone();
            called.retain(|name| calls.contains(&format!("fn:{name}")));
            unmet.extend(function_values(body, strengthened, params));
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
    match item {
        Item::Fn(f) => in_specification_of(f, names),
        Item::Impl(im) => {
            let methods = im.methods.iter();
            methods
                .flat_map(|f| in_specification_of(f, names))
                .collect()
        }
        Item::Test(test) => in_clauses(&test.body, names, &[]),
        Item::TypeAlias(_) => {
            let tokens = code_tokens(&fmt::format_item(item));
            (0..tokens.len())
                .flat_map(|at| functions_at(&tokens, at, names, &[]))
                .collect()
        }
        _ => BTreeSet::new(),
    }
}

fn in_specification_of(f: &FnDef, names: &BTreeSet<String>) -> BTreeSet<String> {
    let mut found = in_clauses(&f.body, names, &f.params);
    let tokens = code_tokens(&fmt::format_fn_signature(f));
    for at in 0..tokens.len() {
        if at == 0 || tokens[at - 1].kind != TokenKind::Fn {
            found.extend(functions_at(&tokens, at, names, &f.params));
        }
    }
    found
}

/// The functions of `names` in the invariants, the measures and the `fail` messages of `body`.
fn in_clauses(body: &Block, names: &BTreeSet<String>, params: &[Param]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let tokens = code_tokens(&fmt::format_block(body, 0));
    // The number of open braces in the clause of a loop, from its keyword to its last brace.
    let mut clause: Option<usize> = None;
    let mut message = false;
    for (at, token) in tokens.iter().enumerate() {
        if message || clause.is_some() {
            found.extend(functions_at(&tokens, at, names, params));
        }
        clause = match (&token.kind, clause) {
            (TokenKind::Invariant, None) => Some(0),
            (TokenKind::Ident(word), None) if word == "decreases" => Some(0),
            (TokenKind::LBrace, Some(depth)) => Some(depth + 1),
            (TokenKind::RBrace, Some(depth)) => Some(depth - 1).filter(|depth| *depth > 0),
            (_, clause) => clause,
        };
        match token.kind {
            TokenKind::Fail => message = true,
            TokenKind::Semi => message = false,
            _ => {}
        }
    }
    found
}

/// The functions of `names` in the token at `at`. A parameter hides the function with its name,
/// but not a call of it.
fn functions_at(
    tokens: &[Token],
    at: usize,
    names: &BTreeSet<String>,
    params: &[Param],
) -> Option<String> {
    let member = at > 0 && tokens[at - 1].kind == TokenKind::Dot;
    let call = tokens.get(at + 1).map(|t| &t.kind) == Some(&TokenKind::LParen);
    let hidden = |name: &String| !call && params.iter().any(|p| p.name == *name);
    match &tokens[at].kind {
        TokenKind::Ident(name) if names.contains(name) && !member && !hidden(name) => {
            Some(name.clone())
        }
        _ => None,
    }
}

/// The tokens of `text`, where the expressions of a format string take its place.
pub(crate) fn code_tokens(text: &str) -> Vec<Token> {
    let mut code = Vec::new();
    let mut tokens = tokenize(text).unwrap_or_default().into_iter().peekable();
    while let Some(token) = tokens.next() {
        let string = |next: &Token| {
            matches!(next.kind, TokenKind::Str(_)) && next.span.start == token.span.end
        };
        let prefix = matches!(&token.kind, TokenKind::Ident(name) if name == "f");
        let format = tokens.next_if(|next| prefix && string(next));
        let format = format.map(|s| parse_expr_str(&text[token.span.start..s.span.end]));
        let Some(Ok(Expr::FormatStr { parts, .. })) = format else {
            code.push(token);
            continue;
        };
        for part in parts {
            if let FormatPart::Expr(e) = part {
                code.extend(code_tokens(&fmt::format_expr(&e)));
                code.push(Token {
                    kind: TokenKind::Comma,
                    span: token.span,
                });
            }
        }
    }
    code
}

/// The functions of `names` that `body` uses as a value. Nobody can tell what calls them.
fn function_values(body: &Block, names: &BTreeSet<String>, params: &[Param]) -> BTreeSet<String> {
    let tokens = code_tokens(&fmt::format_block(body, 0));
    let mut values = BTreeSet::new();
    for at in 0..tokens.len() {
        let call = tokens.get(at + 1).map(|t| &t.kind) == Some(&TokenKind::LParen);
        if !call {
            values.extend(functions_at(&tokens, at, names, params));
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
