//! The only way for a tool to change a source file. A tool says which program it wants, `rewrite`
//! edits the text of the user at the places that differ, and `write_sources` puts it on the disk.
//! Both refuse a text that is not the wanted program or that has lost a comment.

use crate::ai::evidence;
use crate::ast::*;
use crate::check::check_module;
use crate::fmt;
use crate::lexer::{Token, TokenKind, tokenize};
use crate::parser::parse_module;
use crate::workspace::{Sources, load_workspace};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::Hash;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// `old` with the smallest edits that make it the program `wanted`. An error if the difference is
/// not one that an edit can express.
pub fn rewrite(old: &str, wanted: &Module) -> Result<String, String> {
    let module = parse(old)?;
    if fmt::same_program(&module, wanted) {
        return Ok(old.to_string());
    }
    let mut edits = Edits::of(old)?;
    for (before, after) in module.items.iter().zip(&wanted.items) {
        edits.item(before, after)?;
    }
    for item in wanted.items.iter().skip(module.items.len()) {
        edits.append(&fmt::format_item(item));
    }
    accept(old, edits.apply()?, wanted)
}

/// `new` if it is the program `wanted` and has every comment of `old`.
pub fn accept(old: &str, new: String, wanted: &Module) -> Result<String, String> {
    let parsed = parse(&new)?;
    check_edit(old, &new, fmt::same_program(&parsed, wanted))?;
    Ok(new)
}

// Compare the complete program in one pass per tree so generated names
// keep the same scope as in same_program. Borrow untouched items and read
// changed bodies from the edit set instead of cloning the old module.
struct WithBodies<'a>(&'a Module, &'a BTreeMap<usize, Block>);

impl Hash for WithBodies<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let Module {
            name,
            imports,
            items,
            public_symbols,
            private_symbols,
            pure_modules,
            visibility_violations,
        } = self.0;
        (name, imports, items.len()).hash(state);
        for (i, item) in items.iter().enumerate() {
            if let Item::Fn(f) = item {
                std::mem::discriminant(item).hash(state);
                crate::frontend::fn_key::hash_without_body(f, state);
                self.1.get(&i).unwrap_or(&f.body).hash(state);
            } else {
                item.hash(state);
            }
        }
        (
            public_symbols,
            private_symbols,
            pure_modules,
            visibility_violations,
        )
            .hash(state);
    }
}

/// Only the tree parsed from the final text has the updated source positions.
pub(crate) fn accept_parsed(
    old: &str,
    new: String,
    original: &Module,
    bodies: &BTreeMap<usize, Block>,
) -> Result<(String, Module, crate::workspace::ItemRanges), String> {
    let (parsed, ranges) = crate::parser::parse_with_ranges(&new).map_err(parse_error)?;
    let same = fmt::same_meaning(
        &WithBodies(&parsed, &BTreeMap::new()),
        &WithBodies(original, bodies),
    );
    check_edit(old, &new, same)?;
    Ok((new, parsed, ranges.into()))
}

fn check_edit(old: &str, new: &str, same: bool) -> Result<(), String> {
    if !same {
        return Err("the change cannot be written as an edit of the source text".into());
    }
    keeps_parsed_comments(old, new)
}

fn parse(src: &str) -> Result<Module, String> {
    parse_module(src).map_err(parse_error)
}

fn parse_error(e: crate::parser::ParseError) -> String {
    let Span { line, col, .. } = e.span;
    format!("parse error at {line}:{col}: {}", e.message)
}

/// Both texts have already parsed. Only tokenize again if the old text
/// could contain a comment. Markers inside strings take the usual path.
pub(crate) fn keeps_parsed_comments(old: &str, new: &str) -> Result<(), String> {
    if old.contains("//") || old.contains("/*") {
        keeps_comments(old, new)?;
    }
    Ok(())
}

/// An error if a comment of `old` is not in `new`.
pub(crate) fn keeps_comments(old: &str, new: &str) -> Result<(), String> {
    let comments = |src| fmt::comments(src).map_err(|e| e.message);
    let new = comments(new)?;
    let mut rest = new.iter();
    for comment in comments(old)? {
        if !rest.any(|c| *c == comment) {
            return Err(format!("the change would delete the comment `{comment}`"));
        }
    }
    Ok(())
}

fn same<T: Hash + ?Sized>(a: &T, b: &T) -> bool {
    fmt::same_meaning(&a, &b)
}

/// Changes of a source text, by their places in the unchanged text.
pub(crate) struct Edits<'a> {
    src: &'a str,
    tokens: Vec<Token>,
    edits: Vec<(Range<usize>, String)>,
}

impl<'a> Edits<'a> {
    pub(crate) fn of(src: &'a str) -> Result<Self, String> {
        Ok(Edits {
            src,
            tokens: tokenize(src).map_err(|e| e.message)?,
            edits: Vec::new(),
        })
    }

    pub(crate) fn apply(self) -> Result<String, String> {
        Self::apply_ranges(self.src, self.edits)
    }

    pub(crate) fn apply_ranges(
        src: &str,
        mut edits: Vec<(Range<usize>, String)>,
    ) -> Result<String, String> {
        edits.sort_by_key(|(range, _)| (range.start, range.end));
        // Shorthand such as `let (a, b) = e` puts one place of the text into the tree twice.
        edits.dedup();
        let windows = src.contains("\r\n");
        let mut out = String::with_capacity(src.len() + 64);
        let mut at = 0;
        for (range, text) in &edits {
            if range.start < at {
                return Err("two changes overlap in the source text".into());
            }
            out.push_str(&src[at..range.start]);
            if windows {
                out.push_str(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
            } else {
                out.push_str(text);
            }
            at = range.end;
        }
        out.push_str(&src[at..]);
        Ok(out)
    }

    pub(crate) fn replace(&mut self, range: Range<usize>, text: impl Into<String>) {
        self.edits.push((range, text.into()));
    }

    /// The text with only this change.
    pub(crate) fn replacing(mut self, range: Range<usize>, text: &str) -> Result<String, String> {
        self.replace(range, text);
        self.apply()
    }

    fn insert(&mut self, at: usize, text: impl Into<String>) {
        self.replace(at..at, text);
    }

    pub(crate) fn append(&mut self, item: &str) {
        let end = self.src.len();
        let line = if self.src.ends_with('\n') { "" } else { "\n" };
        self.insert(end, format!("{line}\n{}\n", item.trim()));
    }

    fn token_at(&self, start: usize) -> Result<usize, String> {
        self.tokens
            .binary_search_by_key(&start, |t| t.span.start)
            .map_err(|_| "the change is inside a shorthand of the source text".into())
    }

    /// The bracket that closes the one at token `open`.
    fn closing(&self, open: usize) -> Result<usize, String> {
        use TokenKind::*;
        let mut depth = 0usize;
        for (at, token) in self.tokens.iter().enumerate().skip(open) {
            match token.kind {
                LBrace | LParen | LBracket => depth += 1,
                RBrace | RParen | RBracket => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Ok(at);
                    }
                }
                _ => {}
            }
        }
        Err("a bracket is not closed".into())
    }

    /// The text of `block` from `{` to `}`.
    pub(crate) fn block_range(&self, block: &Block) -> Result<Range<usize>, String> {
        let open = self.token_at(block.span.start)?;
        if self.tokens[open].kind != TokenKind::LBrace {
            return Err("the change is in an `else if` without a block".into());
        }
        let close = self.closing(open)?;
        Ok(block.span.start..self.tokens[close].span.end)
    }

    /// The spaces at the start of the line that has `at`.
    fn indent_at(&self, at: usize) -> &'a str {
        let line = self.src[..at].rfind('\n').map_or(0, |n| n + 1);
        let text = &self.src[line..];
        let end = text.find(|c: char| c != ' ' && c != '\t');
        &text[..end.unwrap_or(text.len())]
    }

    fn item(&mut self, old: &Item, new: &Item) -> Result<(), String> {
        match (old, new) {
            _ if same(old, new) => Ok(()),
            (Item::Fn(old), Item::Fn(new)) => self.function(old, new),
            (Item::Test(old), Item::Test(new)) => self.block(&old.body, &new.body),
            (Item::Impl(old), Item::Impl(new)) => {
                for (old, new) in old.methods.iter().zip(&new.methods) {
                    self.function(old, new)?;
                }
                Ok(())
            }
            _ => Err("a tool can only change functions and tests".into()),
        }
    }

    fn function(&mut self, old: &FnDef, new: &FnDef) -> Result<(), String> {
        for (old, new) in old.params.iter().zip(&new.params) {
            self.mode(old.span.start, old.mode, new.mode)?;
        }
        let brace = old.body.span.start;
        let header = self.token_at(old.span.start)?..self.token_at(brace)?;
        // The type of a parameter can have a `uses` of its own.
        let params = |i: &usize| self.tokens[*i].kind == TokenKind::LParen;
        let params = header.clone().find(params).ok_or("a function has no `(`")?;
        let header = self.closing(params)?..header.end;
        let mut clauses = Vec::new();
        for (word, old, new) in [
            (TokenKind::Uses, &old.uses, &new.uses),
            (TokenKind::Fails, &old.fails, &new.fails),
        ] {
            let added = &new[old.len().min(new.len())..];
            if added.is_empty() {
                continue;
            }
            let added = added.join(", ");
            match header.clone().find(|i| self.tokens[*i].kind == word) {
                Some(at) => self.extend_clause(at + 1, &added)?,
                None if word == TokenKind::Uses => clauses.push(format!("uses {{ {added} }}")),
                None => clauses.push(format!("fails {{ {added} }}")),
            }
        }
        if let Some(added) = added_clauses(&old.requires, &new.requires) {
            clauses.extend(self.condition(
                header.clone(),
                TokenKind::Requires,
                "requires",
                added,
            )?);
        }
        if let Some(added) = added_clauses(&old.ensures, &new.ensures) {
            let bind = new.ensures_bind.as_ref();
            let bind = bind.map(|b| format!(" |{b}|")).unwrap_or_default();
            let word = format!("ensures{bind}");
            clauses.extend(self.condition(header, TokenKind::Ensures, &word, added)?);
        }
        clauses.extend(added_measure(&old.decreases, &new.decreases));
        self.clauses(old.span.start, brace, &clauses);
        self.block(&old.body, &new.body)
    }

    /// Puts `added` in the clause `kind` of `header`, or gives the text of a new clause.
    fn condition(
        &mut self,
        header: Range<usize>,
        kind: TokenKind,
        word: &str,
        added: String,
    ) -> Result<Option<String>, String> {
        let end = header.end;
        let Some(at) = header.rev().find(|i| self.tokens[*i].kind == kind) else {
            return Ok(Some(format!("{word} {{ {added} }}")));
        };
        // `ensures |r| { .. }` has a name before the block.
        let open = (at..end).find(|i| self.tokens[*i].kind == TokenKind::LBrace);
        self.extend_clause(open.ok_or("a clause has no `{`")?, &added)?;
        Ok(None)
    }

    /// Puts `added` at the end of the list in the block at the token `open`.
    fn extend_clause(&mut self, open: usize, added: &str) -> Result<(), String> {
        let last = &self.tokens[self.closing(open)? - 1];
        let sep = match last.kind {
            TokenKind::LBrace | TokenKind::Comma => " ",
            _ => ", ",
        };
        self.insert(last.span.end, format!("{sep}{added}"));
        Ok(())
    }

    /// Put `clauses` on lines of their own in front of the block at `brace`.
    fn clauses(&mut self, header: usize, brace: usize, clauses: &[String]) {
        if clauses.is_empty() {
            return;
        }
        let indent = self.indent_at(header);
        let gap = self.src[..brace].trim_end().len();
        let lines: String = clauses
            .iter()
            .map(|clause| format!("\n{indent}    {clause}"))
            .collect();
        if self.src[gap..brace].contains('\n') {
            self.insert(gap, lines);
        } else {
            self.replace(gap..brace, format!("{lines}\n{indent}"));
        }
    }

    fn mode(&mut self, start: usize, old: ParamMode, new: ParamMode) -> Result<(), String> {
        if old == new {
            return Ok(());
        }
        let at = self.token_at(start)?;
        let end = match old {
            ParamMode::Read => start,
            _ => self.tokens[at + 1].span.start,
        };
        self.replace(start..end, new.prefix());
        Ok(())
    }

    fn block(&mut self, old: &Block, new: &Block) -> Result<(), String> {
        if same(old, new) {
            return Ok(());
        }
        let first = old.stmts.iter().zip(&new.stmts);
        let first = first.take_while(|(a, b)| same(*a, *b)).count();
        if new.stmts.len() > old.stmts.len() {
            let added = new.stmts.len() - old.stmts.len();
            self.statements(old, first, &new.stmts[first..first + added])?;
            for (old, new) in old.stmts[first..].iter().zip(&new.stmts[first + added..]) {
                self.statement(old, new)?;
            }
        } else {
            for (old, new) in old.stmts.iter().zip(&new.stmts) {
                self.statement(old, new)?;
            }
        }
        match (&old.tail, &new.tail) {
            (Some(old), Some(new)) => self.expr(old, new, false),
            _ => Ok(()),
        }
    }

    /// Put `added` in front of statement `nth` of `block`.
    fn statements(&mut self, block: &Block, nth: usize, added: &[Stmt]) -> Result<(), String> {
        let range = self.block_range(block)?;
        let outer = self.indent_at(range.start);
        let next = match block.stmts.get(nth) {
            Some(_) if nth == 0 => None,
            Some(stmt) => Some(stmt_start(stmt).ok_or("the change is in front of a shorthand")?),
            None if nth == 0 => None,
            None => Some(match &block.tail {
                Some(tail) => expr_start(tail),
                None => range.end - 1,
            }),
        };
        // A hole right after the `}` of an `if` would read as the operator `?`.
        let after = match (block.stmts.get(nth), &block.tail) {
            (Some(stmt), _) => stmt_start(stmt),
            (None, tail) => tail.as_deref().map(expr_start),
        };
        let end = match (added.last(), after) {
            (Some(Stmt::If { .. }), Some(at)) if self.src[at..].starts_with('?') => ";",
            _ => "",
        };
        let text = |indent: &str| -> String {
            added
                .iter()
                .map(|s| fmt::format_stmt(s, 0).replace('\n', &format!("\n{indent}")))
                .collect::<Vec<_>>()
                .join(&format!("\n{indent}"))
                + end
        };
        if let Some(next) = next {
            // An expression in brackets starts after them.
            let mut first = self.token_at(next)?;
            while first > 0 && self.tokens[first - 1].kind == TokenKind::LParen {
                first -= 1;
            }
            let next = self.tokens[first].span.start;
            let indent = self.indent_at(next).to_string();
            self.insert(next, format!("{}\n{indent}", text(&indent)));
            return Ok(());
        }
        let indent = format!("{outer}    ");
        let inside = &self.src[range.start + 1..range.end - 1];
        let line = inside.find('\n').map_or(inside, |end| &inside[..end]);
        let same_line = line.trim_start();
        // A comment at the end of the line with `{` belongs to this line.
        let at = if same_line.starts_with("//") {
            line.trim_end().len()
        } else {
            line.len() - same_line.len()
        };
        let start = range.start + 1;
        let text = text(&indent);
        if inside.contains('\n') {
            let gap = if at == line.len() || same_line.starts_with("//") {
                String::new()
            } else {
                format!("\n{indent}")
            };
            let from = if same_line.starts_with("//") {
                start + at
            } else {
                start
            };
            self.replace(from..start + at, format!("\n{indent}{text}{gap}"));
        } else {
            let body = inside.trim_end().len().max(at);
            let gap = if body > at {
                format!("\n{indent}")
            } else {
                String::new()
            };
            self.replace(start..start + at, format!("\n{indent}{text}{gap}"));
            self.replace(start + body..range.end - 1, format!("\n{outer}"));
        }
        Ok(())
    }

    fn statement(&mut self, old: &Stmt, new: &Stmt) -> Result<(), String> {
        if same(old, new) {
            return Ok(());
        }
        match (old, new) {
            (
                Stmt::Let {
                    mutable: old_mut,
                    value: old_value,
                    span,
                    ..
                },
                Stmt::Let { mutable, value, .. },
            ) => {
                if !old_mut && *mutable {
                    let at = self.token_at(span.start)?;
                    if self.tokens[at].kind == TokenKind::Let {
                        self.insert(self.tokens[at].span.end, " mut");
                    }
                }
                self.expr(old_value, value, false)
            }
            (
                Stmt::Assign {
                    target: old_target,
                    value: old_value,
                    ..
                },
                Stmt::Assign { target, value, .. },
            ) => {
                match (old_target, target) {
                    (LValue::TableField { key: old, .. }, LValue::TableField { key: new, .. })
                    | (LValue::Index { index: old, .. }, LValue::Index { index: new, .. }) => {
                        self.expr(old, new, false)?;
                    }
                    _ => {}
                }
                self.expr(old_value, value, false)
            }
            (Stmt::Return { value: Some(a), .. }, Stmt::Return { value: Some(b), .. })
            | (
                Stmt::Fail {
                    message: Some(a), ..
                },
                Stmt::Fail {
                    message: Some(b), ..
                },
            )
            | (Stmt::ExprStmt { expr: a, .. }, Stmt::ExprStmt { expr: b, .. }) => {
                self.expr(a, b, false)
            }
            (
                Stmt::If {
                    cond: old_cond,
                    then_blk: old_then,
                    else_blk: old_else,
                    ..
                },
                Stmt::If {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                },
            ) => {
                self.expr(old_cond, cond, false)?;
                self.block(old_then, then_blk)?;
                match (old_else, else_blk) {
                    (Some(old), Some(new)) => self.block(old, new),
                    _ => Ok(()),
                }
            }
            (
                Stmt::While {
                    cond: old_cond,
                    invariants: old_invariants,
                    decreases: old_decreases,
                    body: old_body,
                    span,
                },
                Stmt::While {
                    cond,
                    invariants,
                    decreases,
                    body,
                    ..
                },
            ) => {
                self.expr(old_cond, cond, false)?;
                let mut clauses = Vec::new();
                if let Some(added) = added_clauses(old_invariants, invariants) {
                    let header = self.token_at(span.start)?..self.token_at(old_body.span.start)?;
                    let kind = TokenKind::Invariant;
                    clauses.extend(self.condition(header, kind, "invariant", added)?);
                }
                clauses.extend(added_measure(old_decreases, decreases));
                self.clauses(span.start, old_body.span.start, &clauses);
                self.block(old_body, body)
            }
            (
                Stmt::ForRange {
                    start: a,
                    end: b,
                    body: old_body,
                    ..
                },
                Stmt::ForRange {
                    start: c,
                    end: d,
                    body,
                    ..
                },
            )
            | (
                Stmt::ParFor {
                    start: a,
                    end: b,
                    body: old_body,
                    ..
                },
                Stmt::ParFor {
                    start: c,
                    end: d,
                    body,
                    ..
                },
            ) => {
                self.expr(a, c, true)?;
                self.expr(b, d, true)?;
                self.block(old_body, body)
            }
            (
                Stmt::ForIn {
                    iter: old_iter,
                    body: old_body,
                    ..
                },
                Stmt::ForIn { iter, body, .. },
            ) => {
                self.expr(old_iter, iter, true)?;
                self.block(old_body, body)
            }
            (Stmt::Parallel { body: old, .. }, Stmt::Parallel { body: new, .. })
            | (Stmt::Spawn { body: old, .. }, Stmt::Spawn { body: new, .. })
            | (Stmt::Arena { body: old, .. }, Stmt::Arena { body: new, .. }) => {
                self.block(old, new)
            }
            _ => Err("a tool cannot replace a whole statement".into()),
        }
    }

    /// `operand` tells that something binds the expression to its neighbours, so a new one needs
    /// brackets.
    fn expr(&mut self, old: &Expr, new: &Expr, operand: bool) -> Result<(), String> {
        use Expr::*;
        if same(old, new) {
            return Ok(());
        }
        match (old, new) {
            (Hole { .. }, _) => {
                let range = self.hole_range(old)?;
                let text = match new {
                    Binary { .. } if !operand => fmt::clause_source(new),
                    Binary { .. } => fmt::format_expr(new),
                    _ if operand => format!("({})", fmt::format_expr(new)),
                    _ => fmt::format_expr(new),
                };
                let indent = self.indent_at(range.start);
                self.replace(range, text.replace('\n', &format!("\n{indent}")));
                Ok(())
            }
            (IntLit(_, span), FloatLit(..)) => {
                let at = self.token_at(span.start)?;
                self.replace(self.tokens[at].span.start..self.tokens[at].span.end, {
                    fmt::format_expr(new)
                });
                Ok(())
            }
            (Binary { lhs: a, rhs: b, .. }, Binary { lhs: c, rhs: d, .. }) => {
                self.expr(a, c, true)?;
                self.expr(b, d, true)
            }
            (Unary { expr: a, .. }, Unary { expr: b, .. })
            | (FieldAccess { expr: a, .. }, FieldAccess { expr: b, .. })
            | (Try { expr: a, .. }, Try { expr: b, .. }) => self.expr(a, b, true),
            (Old(a, _), Old(b, _))
            | (Declassify { expr: a, .. }, Declassify { expr: b, .. })
            | (Sanitize { expr: a, .. }, Sanitize { expr: b, .. })
            | (Comptime { expr: a, .. }, Comptime { expr: b, .. })
            | (TableIndex { key: a, .. }, TableIndex { key: b, .. })
            | (Closure { body: a, .. }, Closure { body: b, .. }) => self.expr(a, b, false),
            (StructLit { fields: a, .. }, StructLit { fields: b, .. })
            | (VariantLit { fields: a, .. }, VariantLit { fields: b, .. }) => {
                for ((_, a), (_, b)) in a.iter().zip(b) {
                    self.expr(a, b, false)?;
                }
                Ok(())
            }
            (VecLit { elems: a, .. }, VecLit { elems: b, .. }) => {
                for (a, b) in a.iter().zip(b) {
                    self.expr(a, b, false)?;
                }
                Ok(())
            }
            (Call { args: a, .. }, Call { args: b, .. }) => self.args(a, b),
            (
                MethodCall {
                    receiver: old_receiver,
                    args: a,
                    span,
                    ..
                },
                MethodCall {
                    receiver, args: b, ..
                },
            ) => {
                if old_receiver != receiver {
                    let token = self.tokens[self.token_at(span.start)?].span;
                    if &self.src[token.start..token.end] == old_receiver {
                        self.replace(token.start..token.end, fmt::generic_source(receiver));
                    }
                }
                self.args(a, b)
            }
            (
                MethodCallExpr {
                    receiver: old_receiver,
                    args: a,
                    ..
                },
                MethodCallExpr {
                    receiver, args: b, ..
                },
            ) => {
                self.expr(old_receiver, receiver, true)?;
                self.args(a, b)
            }
            (
                IfExpr {
                    cond: old_cond,
                    then_blk: old_then,
                    else_blk: old_else,
                    ..
                },
                IfExpr {
                    cond,
                    then_blk,
                    else_blk,
                    ..
                },
            ) => {
                self.expr(old_cond, cond, false)?;
                self.block(old_then, then_blk)?;
                self.block(old_else, else_blk)
            }
            (
                Match {
                    scrutinee: old_scrutinee,
                    arms: old_arms,
                    ..
                },
                Match {
                    scrutinee, arms, ..
                },
            ) => {
                self.expr(old_scrutinee, scrutinee, false)?;
                for (old, new) in old_arms.iter().zip(arms) {
                    if let (Some(old), Some(new)) = (&old.guard, &new.guard) {
                        self.expr(old, new, false)?;
                    }
                    self.expr(&old.body, &new.body, false)?;
                }
                Ok(())
            }
            (TierRpc { body: a, .. }, TierRpc { body: b, .. }) => self.block(a, b),
            (
                Handle {
                    body: old_body,
                    arms: old_arms,
                    ..
                },
                Handle { body, arms, .. },
            ) => {
                self.expr(old_body, body, false)?;
                for (old, new) in old_arms.iter().zip(arms) {
                    self.expr(&old.body, &new.body, false)?;
                }
                Ok(())
            }
            _ => Err("a tool cannot replace this expression".into()),
        }
    }

    fn args(&mut self, old: &[CallArg], new: &[CallArg]) -> Result<(), String> {
        for (old, new) in old.iter().zip(new) {
            self.mode(old.span.start, old.mode, new.mode)?;
            self.expr(&old.expr, &new.expr, false)?;
        }
        Ok(())
    }

    /// The text of the hole `hole`, with its name.
    pub(crate) fn hole_range(&self, hole: &Expr) -> Result<Range<usize>, String> {
        let at = self.token_at(hole.span().start)?;
        let named = matches!(hole, Expr::Hole { name: Some(_), .. });
        let last = self.tokens[at + usize::from(named)].span.end;
        Ok(self.tokens[at].span.start..last)
    }
}

fn added_clauses(old: &[Expr], new: &[Expr]) -> Option<String> {
    let added = new.get(old.len()..).filter(|added| !added.is_empty())?;
    let texts: Vec<String> = added.iter().map(fmt::clause_source).collect();
    Some(texts.join(", "))
}

fn added_measure(old: &Option<Expr>, new: &Option<Expr>) -> Option<String> {
    let new = new.as_ref().filter(|_| old.is_none())?;
    Some(format!("decreases {{ {} }}", fmt::clause_source(new)))
}

/// Where `stmt` starts in the text, if its first token is known.
fn stmt_start(stmt: &Stmt) -> Option<usize> {
    match stmt {
        Stmt::Assign { target, .. } => match target {
            LValue::Var(_, span)
            | LValue::Field { span, .. }
            | LValue::TableField { span, .. }
            | LValue::Index { span, .. } => Some(span.start),
        },
        Stmt::ExprStmt { expr, .. } => Some(expr_start(expr)),
        Stmt::Let { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Fail { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::ForRange { span, .. }
        | Stmt::ForIn { span, .. }
        | Stmt::ParFor { span, .. }
        | Stmt::Parallel { span, .. }
        | Stmt::Spawn { span, .. }
        | Stmt::Arena { span, .. }
        | Stmt::Break(span)
        | Stmt::Continue(span) => Some(span.start),
    }
}

fn expr_start(expr: &Expr) -> usize {
    match expr {
        Expr::Binary { lhs: inner, .. }
        | Expr::FieldAccess { expr: inner, .. }
        | Expr::Try { expr: inner, .. }
        | Expr::MethodCallExpr {
            receiver: inner, ..
        } => expr_start(inner).min(expr.span().start),
        _ => expr.span().start,
    }
}

/// The new text of one source file.
pub struct SourceChange<'a> {
    pub path: &'a Path,
    /// The text that the tool has read.
    pub old: &'a str,
    pub new: &'a str,
}

/// Replace the text of every file in `changes`, or of none of them. With a `root`, every file must
/// be in this folder after all symbolic links. `checked` are the other files whose calls the tool
/// has checked, since a new precondition binds every caller. Returns the files that have a new text.
pub fn write_sources(
    root: Option<&Path>,
    changes: &[SourceChange<'_>],
    checked: &[&Path],
) -> Result<Vec<PathBuf>, String> {
    let known = changes.iter().map(|c| c.path);
    let known = known.chain(checked.iter().copied());
    let known: Vec<PathBuf> = known.filter_map(|p| p.canonicalize().ok()).collect();
    let mut sources = Sources::disk();
    for change in changes {
        sources.insert(change.path, change.new.to_owned());
    }
    write_checked(root, changes, |SourceChange { old, new, .. }, target| {
        parse(new)?;
        keeps_comments(old, new)?;
        unmet_in_callers(root, target, old, new, &sources, &known)
    })
}

/// `write_sources` for `syntax_fix`, which has checked each program itself. The old text need not
/// parse, and the file can be one that only has programs in it.
pub(crate) fn write_respelled(changes: &[SourceChange<'_>]) -> Result<Vec<PathBuf>, String> {
    write_checked(None, changes, |_, _| Ok(()))
}

/// Replaces every text that `check` accepts, or none. `check` also gets the file behind the links.
fn write_checked(
    root: Option<&Path>,
    changes: &[SourceChange<'_>],
    check: impl Fn(&SourceChange<'_>, &Path) -> Result<(), String>,
) -> Result<Vec<PathBuf>, String> {
    let mut staged: Vec<(&Path, &str, Staged)> = Vec::new();
    for change in changes {
        let SourceChange { path, old, new } = change;
        if old == new {
            continue;
        }
        let refuse = |why: String| format!("'{}' is not changed: {why}", path.display());
        if let Some(root) = root
            && !is_inside(root, path)
        {
            return Err(refuse(format!("it is not in '{}'", root.display())));
        }
        let stage = Staged::source(path, old, new).map_err(refuse)?;
        if staged.iter().any(|(_, _, s)| s.target == stage.target) {
            return Err(refuse("there are two changes for this file".into()));
        }
        check(change, &stage.target).map_err(refuse)?;
        staged.push((path, old, stage));
    }
    let mut written: Vec<(&Path, &str)> = Vec::new();
    for (path, old, staged) in staged {
        if let Err(e) = staged.commit() {
            let mut message = format!("'{}' is not changed: {e}", path.display());
            for (path, old) in written.into_iter().rev() {
                let undone = Staged::new(path, old).and_then(Staged::commit);
                if let Err(e) = undone {
                    message += &format!("; '{}' keeps its new text: {e}", path.display());
                }
            }
            return Err(message);
        }
        written.push((path, old));
    }
    Ok(written.into_iter().map(|(p, _)| p.to_path_buf()).collect())
}

/// An error if a function of the file `path` gets a precondition, and a file that is not `known`
/// imports this file and is not proven to meet it. `sources` has the new texts.
fn unmet_in_callers(
    root: Option<&Path>,
    path: &Path,
    old: &str,
    new: &str,
    sources: &Sources,
    known: &[PathBuf],
) -> Result<(), String> {
    let stronger = evidence::strengthened(&parse(old)?, &parse(new)?);
    let Some(folder) = path.parent().filter(|_| !stronger.is_empty()) else {
        return Ok(());
    };
    let project = folder.ancestors().find(|p| p.join("axiom.toml").is_file());
    let root = root.and_then(|root| root.canonicalize().ok());
    let mut files = Vec::new();
    for all in root.as_deref().into_iter().chain(project) {
        files.extend(files_that_can_call(all)?);
    }
    // Without a manifest, an import starts in the folder of the file that has it.
    for entries in folder.ancestors().filter_map(|p| std::fs::read_dir(p).ok()) {
        files.extend(entries.flatten().map(|entry| entry.path()));
    }
    files.retain(|file| file.extension().is_some_and(|e| e == "ax"));
    for file in files {
        if file.canonicalize().is_ok_and(|file| known.contains(&file)) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        // In comments too, since this text need not be a program.
        let mut words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
        let Some(name) = words.find(|word| stronger.contains(*word)) else {
            continue;
        };
        let refuse = |name: &str, why: &str| {
            let file = file.display();
            Err(format!(
                "`{name}` would get a precondition, and {why} '{file}'"
            ))
        };
        const BROKEN: &str = "nobody can check the calls in the broken file";
        // Nobody knows what a file with an error imports.
        let (Ok(before), Ok(after)) = (load_workspace(&file), sources.load(&file)) else {
            return refuse(name, BROKEN);
        };
        // An import can come through another file.
        if !before.files.values().any(|(file, _, _)| file == path) {
            continue;
        }
        if check_module(&after.merged).has_errors() {
            return refuse(name, BROKEN);
        }
        let joined = evidence::strengthened(&before.merged, &after.merged);
        let unmet = evidence::unmet_preconditions(&after.merged, &joined);
        if let Some(unmet) = unmet.first() {
            let is_own = |own: &&String| unmet == *own || unmet.ends_with(&format!("__{own}"));
            let name = stronger.iter().find(is_own).unwrap_or(unmet);
            return refuse(name, "no proof shows that it holds for the calls in");
        }
    }
    Ok(())
}

/// The `.ax` files at or below `root`, also behind symbolic links: every file from which code can
/// use the code in `root`. Each file comes once, under its own path if it has one below `root`.
pub(crate) fn files_that_can_call(root: &Path) -> Result<Vec<PathBuf>, String> {
    const MAX_ENTRIES: usize = 200_000;
    std::fs::metadata(root).map_err(|e| format!("cannot read '{}': {e}", root.display()))?;
    let mut paths = vec![root.to_path_buf()];
    let mut links = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut files = Vec::new();
    let mut entries = 0;
    while let Some(path) = paths.pop().or_else(|| links.pop_first()) {
        // A link can lead to nothing.
        let Ok(target) = path.canonicalize() else {
            continue;
        };
        let is_file = target.is_file();
        if !visited.insert(target) {
            continue;
        }
        if is_file {
            files.push(path);
            continue;
        }
        for entry in std::fs::read_dir(&path).into_iter().flatten().flatten() {
            entries += 1;
            if entries > MAX_ENTRIES {
                let root = root.display();
                return Err(format!("'{root}' has more than {MAX_ENTRIES} files"));
            }
            let path = entry.path();
            let name = entry.file_name();
            let skipped = name == "target" || name == "node_modules";
            let hidden = name.as_encoded_bytes().starts_with(b".");
            let wanted = if path.is_dir() {
                !skipped && !hidden
            } else {
                path.extension().is_some_and(|e| e == "ax")
            };
            if !wanted {
                continue;
            }
            if path.is_symlink() {
                links.insert(path);
            } else {
                paths.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Whether `path` is in the folder `root` after all symbolic links.
pub fn is_inside(root: &Path, path: &Path) -> bool {
    match (root.canonicalize(), path.canonicalize()) {
        (Ok(root), Ok(path)) => path.starts_with(root),
        _ => false,
    }
}

/// Write a file that a tool makes. A failure leaves the file that was there.
pub fn write_output(path: &Path, text: &str) -> Result<(), String> {
    let write = Staged::new(path, text).and_then(Staged::commit);
    write.map_err(|e| format!("failed writing '{}': {e}", path.display()))
}

/// A complete new text next to the file that it will replace.
struct Staged {
    temporary: PathBuf,
    target: PathBuf,
}

impl Staged {
    fn source(path: &Path, old: &str, new: &str) -> Result<Self, String> {
        let now = std::fs::read(path).map_err(|e| e.to_string())?;
        if now != old.as_bytes() {
            return Err("the file has changed since the tool read it".into());
        }
        Self::new(path, new)
    }

    fn new(path: &Path, text: &str) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let target = match path.canonicalize() {
            Ok(target) => target,
            Err(_) if path.is_symlink() => return Err("the link leads to no file".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => path.to_path_buf(),
            Err(e) => return Err(e.to_string()),
        };
        let permissions = match std::fs::metadata(&target) {
            Ok(meta) if meta.permissions().readonly() => return Err("the file is read-only".into()),
            Ok(meta) => Some(meta.permissions()),
            Err(_) => None,
        };
        let name = target.file_name().ok_or("the path has no file name")?;
        let nth = NEXT.fetch_add(1, Ordering::Relaxed);
        let temporary = target.with_file_name(format!(
            ".{}.{}-{nth}.tmp",
            name.to_string_lossy(),
            std::process::id()
        ));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| e.to_string())?;
        let staged = Staged { temporary, target };
        let write = || -> std::io::Result<()> {
            file.write_all(text.as_bytes())?;
            if let Some(permissions) = permissions {
                file.set_permissions(permissions)?;
            }
            file.sync_all()
        };
        write().map_err(|e| e.to_string())?;
        Ok(staged)
    }

    fn commit(self) -> Result<(), String> {
        std::fs::rename(&self.temporary, &self.target).map_err(|e| e.to_string())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        // After `commit` there is no temporary file.
        let _ = std::fs::remove_file(&self.temporary);
    }
}
