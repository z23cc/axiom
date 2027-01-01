//! Old spellings that still parse. Each one gives the same tree as its new spelling, so nothing
//! behind the parser knows about them: the parser notes the place, and `fix --syntax` edits it.

use super::{ParseError, Parser, QuickFix};
use crate::ast::{Module, Span};
use crate::lexer::{Token, TokenKind};
use std::ops::Range;

/// What is wrong with an old spelling. The code never changes, also when the warning becomes an
/// error.
#[derive(Debug)]
pub(super) struct Rule {
    code: &'static str,
    message: &'static str,
}

macro_rules! rules {
    ($($name:ident $code:literal $message:literal;)*) => {
        $(pub(super) const $name: &Rule = &Rule { code: $code, message: $message };)*
    };
}

rules! {
    FIELD_INIT "SYNTAX_FIELD_INIT" "write a field that takes the variable of its name once: `x` for `x: x`";
    IF_SEMICOLON "SYNTAX_IF_SEMICOLON" "no `;` after the block of an `if` statement";
    IMPORT_SEMICOLON "SYNTAX_IMPORT_SEMICOLON" "end an `import` with `;`";
    MAP_TYPE "SYNTAX_MAP_TYPE" "write the key and the value type: `Map<u64, u64>` for `Map`";
    MODULE_SEMICOLON "SYNTAX_MODULE_SEMICOLON" "no `;` after the module name";
    NUMBER "SYNTAX_NUMBER" "write a number without leading zeros and its prefix in lower case";
    PAYLOAD_PATTERN "SYNTAX_PAYLOAD_PATTERN" "show that the pattern ignores a value: `Some(_)` for `Some`";
    RANGE_NEW "SYNTAX_RANGE_NEW" "write `(a..b)` for `Range.new(a, b)`";
    REPEATED_CLAUSE "SYNTAX_REPEATED_CLAUSE" "write one clause of a kind, with commas in it";
    TEST_NAME "SYNTAX_TEST_NAME" "write the name of a test as a string";
    TUPLE_FIELD "SYNTAX_TUPLE_FIELD" "write `.0` for `._0`";
    TUPLE_TYPE "SYNTAX_TUPLE_TYPE" "write `(A, B)` for `Tuple2<A, B>`";
    TUPLE_VALUE "SYNTAX_TUPLE_VALUE" "write `(a, b)` for `new Tuple2 { _0: a, _1: b }`";
    TYPE_PARENS "SYNTAX_TYPE_PARENS" "no parentheses around a single type";
    UNIT_RETURN "SYNTAX_UNIT_RETURN" "leave out the result type of a function without a result";
    UNIT_VARIANT "SYNTAX_UNIT_VARIANT" "write `E.A` for `new E.A {}`";
}

/// An old spelling in a source text.
#[derive(Debug, Clone)]
pub struct Spelling {
    pub code: &'static str,
    pub message: &'static str,
    pub span: Span,
    /// The new spelling of the whole `span`. None if it has to be written by hand.
    pub fix: Option<QuickFix>,
    /// The same change in small parts, so that the text between them stays as it is.
    pub(crate) edits: Edits,
}

/// Parts of a text with their new text, in order.
pub(crate) type Edits = Vec<(Range<usize>, String)>;

/// A rule and the changes of the text for it.
pub(super) struct Note {
    rule: &'static Rule,
    edits: Edits,
    by_hand: bool,
}

/// The module and every old spelling in its text.
pub(crate) fn parse_with_spellings(src: &str) -> Result<(Module, Vec<Spelling>), ParseError> {
    let mut parser = Parser::new(src)?;
    let module = parser.parse_arrays(None)?;
    let lines: Vec<usize> = std::iter::once(0)
        .chain(src.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let mut notes: Vec<Spelling> = parser
        .spellings
        .iter()
        .filter_map(|note| note.render(src, &lines))
        .collect();
    notes.sort_by_key(|s| (s.span.start, s.span.end, s.code));
    Ok((module, notes))
}

impl Note {
    fn render(&self, src: &str, lines: &[usize]) -> Option<Spelling> {
        let start = self.edits.first()?.0.start;
        let end = self.edits.last()?.0.end;
        let line = lines.partition_point(|&at| at <= start);
        let span = Span {
            line,
            col: src[lines[line - 1]..start].chars().count() + 1,
            start,
            end,
        };
        let (fix, edits) = self.fix(src, span).unzip();
        Some(Spelling {
            code: self.rule.code,
            message: self.rule.message,
            span,
            fix,
            edits: edits.unwrap_or_default(),
        })
    }

    fn fix(&self, src: &str, span: Span) -> Option<(QuickFix, Edits)> {
        if self.by_hand {
            return None;
        }
        let mut edits = Vec::new();
        let mut replacement = String::new();
        let mut at = span.start;
        for (range, text) in &self.edits {
            replacement += src.get(at..range.start)?;
            let mut text = text.clone();
            keep_comments(src.get(range.clone())?, &mut text)?;
            replacement += &text;
            edits.push((range.clone(), text));
            at = range.end;
        }
        Some((QuickFix { span, replacement }, edits))
    }
}

/// Adds the comments of `removed`, a part of a text without strings, to its new text.
fn keep_comments(removed: &str, new: &mut String) -> Option<()> {
    if !removed.contains("//") && !removed.contains("/*") {
        return Some(());
    }
    let last = removed.rsplit('\n').next()?;
    let indent = &last[..last.len() - last.trim_start().len()];
    for comment in crate::frontend::fmt::comments(removed).ok()? {
        if !new.ends_with(char::is_whitespace) {
            new.push(' ');
        }
        *new += &comment;
        if comment.starts_with("//") {
            *new += &format!("\n{indent}    ");
        } else {
            new.push(' ');
        }
    }
    Some(())
}

impl Parser {
    pub(super) fn old<const N: usize>(
        &mut self,
        rule: &'static Rule,
        edits: [(Range<usize>, &str); N],
    ) {
        self.old_parts(rule, edits.map(|(range, text)| (range, text.into())).into());
    }

    pub(super) fn old_parts(&mut self, rule: &'static Rule, edits: Edits) {
        self.spellings.push(Note {
            rule,
            edits,
            by_hand: false,
        });
    }

    /// Notes an old spelling that no edit of its place can replace.
    pub(super) fn old_by_hand(&mut self, rule: &'static Rule, range: Range<usize>) {
        self.spellings.push(Note {
            rule,
            edits: vec![(range, String::new())],
            by_hand: true,
        });
    }

    /// Where the next token starts.
    pub(super) fn here(&self) -> usize {
        self.peek().span.start
    }

    /// Where the last token ends. It can be the first half of `>>` or `>=`.
    pub(super) fn consumed_end(&self) -> usize {
        match self.split_tokens.last() {
            Some((at, _)) if *at == self.pos => self.tokens[self.pos].span.start,
            _ => self
                .pos
                .checked_sub(1)
                .map_or(0, |at| self.tokens[at].span.end),
        }
    }

    /// `text` is the source of `token`, which starts at the place `start` of the whole text.
    pub(super) fn number_spelling(token: &Token, text: &str) -> Option<Note> {
        if !matches!(token.kind, TokenKind::Int(_)) {
            return None;
        }
        let start = token.span.start;
        let edit = match text.as_bytes() {
            [b'0', letter @ (b'X' | b'B' | b'O'), ..] => {
                let letter = char::from(letter.to_ascii_lowercase());
                (start + 1..start + 2, letter.to_string())
            }
            [b'0', b'0'..=b'9' | b'_', ..] => {
                let digits = text.trim_start_matches(['0', '_']).len().max(1);
                (start..start + text.len() - digits, String::new())
            }
            _ => return None,
        };
        Some(Note {
            rule: NUMBER,
            edits: vec![edit],
            by_hand: false,
        })
    }

    /// Notes `Range.new(a, b)`, which starts at `start` and was just parsed up to its `)`.
    pub(super) fn old_range(&mut self, start: usize, open: usize, second: usize) {
        let token = |at| self.tokens.binary_search_by_key(&at, |t| t.span.start);
        let (Ok(open), Ok(second)) = (token(open), token(second)) else {
            return;
        };
        let close = self.pos - 1;
        let last = close - usize::from(self.tokens[close - 1].kind == TokenKind::Comma);
        let end = |at: usize| self.tokens[at].span.end;
        let edits = [
            (start..end(open), "("),
            (end(second - 2)..self.tokens[second].span.start, ".."),
            (end(last - 1)..end(close), ")"),
        ];
        self.old(RANGE_NEW, edits);
    }
}

/// The last clause of a function, to join a clause of the same kind to it.
pub(super) struct Clause {
    kind: TokenKind,
    /// Where its entries end.
    end: usize,
    is_empty: bool,
}

impl Parser {
    /// Notes the clause that starts with token `first` and was just parsed, if it repeats one.
    pub(super) fn repeated_clause(&mut self, clauses: &mut Vec<Clause>, first: usize) {
        let keyword = self.tokens[first].clone();
        let close = self.pos - 1;
        let Some(open) = (first..close).find(|&at| self.tokens[at].kind == TokenKind::LBrace)
        else {
            return;
        };
        let is_empty = open + 1 == close;
        if clauses.last().is_some_and(|last| last.kind == keyword.kind) {
            let last = clauses.last().unwrap();
            let comma = if last.is_empty || is_empty { "" } else { ", " };
            let range = last.end..self.tokens[open + 1].span.start;
            self.old(REPEATED_CLAUSE, [(range, comma)]);
        } else if clauses.iter().any(|c| c.kind == keyword.kind) {
            self.old_by_hand(REPEATED_CLAUSE, keyword.span.start..keyword.span.end);
        }
        let comma = self.tokens[close - 1].kind == TokenKind::Comma;
        clauses.push(Clause {
            kind: keyword.kind,
            end: self.tokens[close - 1 - usize::from(comma)].span.end,
            is_empty,
        });
    }
}
