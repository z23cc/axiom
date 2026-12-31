//! What a proof report shows. A tool may call something good only because of a proof, never because
//! nothing was found.

use crate::acp::FullCheckReport;
use crate::ai::program::Loaded;
use crate::ai::synth::fn_has_hole;
use crate::ast::*;
use crate::fmt;
use crate::frontend::namespaces::item_name;
use crate::fuzzer::FuzzReport;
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

/// The number of inputs that a function ran on, without the ones that `requires` rejects.
pub(crate) fn fuzz_executed(report: &FuzzReport) -> u64 {
    report.functions.iter().map(|f| f.executed).sum()
}

/// What the `test` blocks of a module show.
#[derive(Default)]
pub(crate) struct TestRun {
    pub total: usize,
    /// The tests that ran to their end and check something.
    pub passed: Vec<String>,
    /// The tests that ran to their end and check nothing. They show nothing.
    pub empty: Vec<String>,
    pub failures: Vec<String>,
}

impl TestRun {
    pub fn summary(&self) -> String {
        if self.total == 0 {
            return "tests: there is none".into();
        }
        let mut text = format!("tests: {}/{} passed", self.passed.len(), self.total);
        if !self.empty.is_empty() {
            text += &format!("; without a check: {}", self.empty.join(", "));
        }
        text
    }
}

pub(crate) fn run_tests(module: &Module) -> TestRun {
    let mut run = TestRun::default();
    for item in &module.items {
        let Item::Test(test) = item else { continue };
        run.total += 1;
        let name = format!("`{}`", test.name);
        match Interpreter::new(module, 0xA10_7E57).run_test(test) {
            Ok(()) if checks_something(module, &test.body) => run.passed.push(name),
            Ok(()) => run.empty.push(name),
            Err(fault) => {
                let why = fault.display();
                run.failures.push(format!("test {name} failed: {why}"));
            }
        }
    }
    run
}

/// Whether `body` can reach an assertion, or a function with an `ensures`, which a call checks.
pub(crate) fn checks_something(module: &Module, body: &Block) -> bool {
    let mut calls = BTreeSet::new();
    collect_block_calls(body, &mut calls);
    let mut seen = BTreeSet::new();
    while let Some(call) = calls.pop_first() {
        if call == "fn:assert" || call == "fn:assert_eq" {
            return true;
        }
        if !seen.insert(call.clone()) {
            continue;
        }
        let called = module.items.iter().flat_map(|item| match item {
            Item::Fn(f) if call.strip_prefix("fn:") == Some(&f.name) => vec![f],
            Item::Impl(im) => {
                let name = call.strip_prefix("method:");
                let methods = im.methods.iter();
                methods.filter(|f| name == Some(&f.name)).collect()
            }
            _ => Vec::new(),
        });
        for f in called {
            if !f.ensures.is_empty() {
                return true;
            }
            collect_block_calls(&f.body, &mut calls);
        }
    }
    false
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

/// The functions and the methods of `items`, each with whether it is a method.
fn functions(items: &[Item]) -> impl Iterator<Item = (bool, &FnDef)> {
    items.iter().flat_map(|item| {
        let (method, functions) = match item {
            Item::Fn(f) => (false, std::slice::from_ref(f)),
            Item::Impl(im) => (true, im.methods.as_slice()),
            _ => (false, [].as_slice()),
        };
        functions.iter().map(move |f| (method, f))
    })
}

/// The functions of `names` in the code `text`, and the names of the methods that it calls.
fn called(text: &str, names: &BTreeSet<String>, params: &[Param]) -> BTreeSet<(bool, String)> {
    let tokens = code_tokens(text);
    let functions = (0..tokens.len()).filter_map(|at| functions_at(&tokens, at, names, params));
    let methods = tokens.windows(3).filter_map(|t| match &t[1].kind {
        TokenKind::Ident(name) if t[0].kind == TokenKind::Dot => {
            (t[2].kind == TokenKind::LParen).then(|| name.clone())
        }
        _ => None,
    });
    let functions = functions.map(|name| (false, name));
    functions.chain(methods.map(|name| (true, name))).collect()
}

/// The item of the file that makes a promise of `before` mean something else in `after`, whose file
/// only has more items at its end. A signature and a refinement type are promises, and so is
/// everything that these or a contract call. A function with a hole meant nothing yet.
pub(crate) fn changed_promise(before: &Loaded, after: &Loaded) -> Option<String> {
    let (old, new) = (before.own_items(), after.own_items());
    let same_types =
        |(a, b): &(&Item, &Item)| !matches!(a, Item::TypeAlias(_)) || fmt::same_meaning(*a, *b);
    let mut items = old.iter().zip(new);
    if let Some((item, _)) = items.find(|pair| !same_types(pair)) {
        return item_name(item).map(str::to_owned);
    }
    let mut changed = BTreeSet::new();
    for ((method, f), (_, now)) in functions(old).zip(functions(new)) {
        let mut same_body = now.clone();
        same_body.body = f.body.clone();
        if !fmt::same_meaning(f, &same_body) {
            return Some(f.name.clone());
        }
        if !fn_has_hole(f) && !fmt::same_meaning(f, now) {
            changed.insert((method, f.name.clone()));
        }
    }

    let whole = &before.whole().items;
    let names = functions(whole).map(|(_, f)| f.name.clone()).collect();
    let mut promised = Vec::new();
    for item in whole {
        if let Item::TypeAlias(_) = item {
            promised.extend(called(&fmt::format_item(item), &names, &[]));
        }
    }
    for (_, f) in functions(whole) {
        for clause in &f.requires {
            promised.extend(called(&fmt::format_expr(clause), &names, &f.params));
        }
        let mut variables = f.params.clone();
        variables.extend(f.ensures_bind.iter().map(|name| Param {
            mode: ParamMode::Read,
            name: name.clone(),
            ty: f.ret_ty.clone(),
            span: f.span,
        }));
        for clause in &f.ensures {
            promised.extend(called(&fmt::format_expr(clause), &names, &variables));
        }
    }
    let mut seen = BTreeSet::new();
    while let Some(next) = promised.pop() {
        if changed.contains(&next) {
            return Some(next.1);
        }
        if !seen.insert(next.clone()) {
            continue;
        }
        for (_, f) in functions(whole).filter(|(method, f)| (*method, &f.name) == (next.0, &next.1))
        {
            promised.extend(called(&fmt::format_block(&f.body, 0), &names, &f.params));
        }
    }
    None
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
