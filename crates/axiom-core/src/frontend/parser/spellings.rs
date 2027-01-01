//! Old spellings that still parse. The parser notes the place, and `fix --syntax` edits it. Nothing
//! behind the parser knows about them.
//!
//! Most of them give the same tree as their new spelling. The others are in `calls` and `forms`, and
//! some of those depend on the type of a value: see `Want`.

use super::{ParseError, Parser, QuickFix};
use crate::ast::{Module, Span};
use crate::lexer::{Token, TokenKind};
use crate::opt::shorthand::{Holds, Sites};
use std::ops::Range;

mod calls;
mod forms;
pub(super) use forms::WholeVariant;

/// What is wrong with an old spelling. The code never changes, also when the warning becomes an
/// error.
#[derive(Debug, PartialEq)]
pub(super) struct Rule {
    code: &'static str,
    message: &'static str,
    /// Whether the new spelling has the same tree.
    same_tree: bool,
}

macro_rules! rules {
    ($same_tree:literal $($name:ident $code:literal $message:literal;)*) => {
        $(pub(super) const $name: &Rule =
            &Rule { code: $code, message: $message, same_tree: $same_tree };)*
    };
}

rules! { false
    BOOL_COMPARE "SYNTAX_BOOL_COMPARE" "write `b` for `b == true`, and `!b` for `b == false`";
    BOOL_MATCH "SYNTAX_BOOL_MATCH" "write an `if` for a `match` of a `bool`";
    BYTES "SYNTAX_BYTES" "write `byte_size` for `bytes`";
    CHANNEL_SIZE "SYNTAX_CHANNEL_SIZE" "no argument: a `Channel` has no size";
    CLOCK_NAME "SYNTAX_CLOCK_NAME" "write `unix_seconds` for `now`, and `monotonic_ms`, `monotonic_ns` and `monotonic_us` for `now_ms`, `now_ns` and `elapsed_us`";
    COMPOUND_ASSIGN "SYNTAX_COMPOUND_ASSIGN" "write `x += y` for `x = x + y`";
    FIND_OPT "SYNTAX_FIND_OPT" "write `find` for `find_opt`";
    GET_OPT "SYNTAX_GET_OPT" "write `get` for `get_opt`";
    INDEX_SET "SYNTAX_INDEX_SET" "write `v[i] = x` for `v.set(i, x)`";
    LIST_NEW "SYNTAX_LIST_NEW" "write `[]` for a new `Vec`, with a type on the variable";
    LIST_TYPE "SYNTAX_LIST_TYPE" "write the type of the elements: `Vec<str>.with_capacity(n)`";
    MAP_NEW "SYNTAX_MAP_NEW" "write the key and the value type: `Map<str, u64>.new()`";
    OPTION_PATTERN "SYNTAX_OPTION_PATTERN" "write `Some(x)`, `None`, `Ok(x)` and `Err(e)` without the type in a pattern";
    OPTION_VALUE "SYNTAX_OPTION_VALUE" "write `Some(x)`, `None`, `Ok(x)` and `Err(e)` for a value";
    RANGE_PARENS "SYNTAX_RANGE_PARENS" "no parentheses around the range of a `for`";
    TAIL_RETURN "SYNTAX_TAIL_RETURN" "end a function with its value, without `return`";
    TEXT_CONCAT "SYNTAX_TEXT_CONCAT" "write `f\"{a}{b}\"` for `Str.concat(a, b)`";
    TEXT_EQ "SYNTAX_TEXT_EQ" "write `a == b` for `Str.eq(a, b)`";
    TEXT_FIND_BYTE "SYNTAX_TEXT_FIND_BYTE" "write `s.find_byte(b, from)`, which gives an `Option`";
    TEXT_METHOD "SYNTAX_TEXT_METHOD" "call the method of the text";
    TEXT_RANGE "SYNTAX_TEXT_RANGE" "write `s.slice_eq(a, b, t)` or `s.slices_eq(a, b, c, d)` with the ends of the parts, such as `n +% len`, not their lengths";
    UNIT_VALUE "SYNTAX_UNIT_VALUE" "no `()` at the end of a function without a result";
    VIEW "SYNTAX_VIEW" "no `view()` to read an element";
}

rules! { true
    FIELD_INIT "SYNTAX_FIELD_INIT" "write a field that takes the variable of its name once: `x` for `x: x`";
    IF_SEMICOLON "SYNTAX_IF_SEMICOLON" "no `;` after the block of an `if` statement";
    IMPORT_SEMICOLON "SYNTAX_IMPORT_SEMICOLON" "end an `import` with `;`";
    MAP_TYPE "SYNTAX_MAP_TYPE" "write the key and the value type: `Map<u64, u64>` for `Map`";
    MODULE_SEMICOLON "SYNTAX_MODULE_SEMICOLON" "no `;` after the module name";
    NUMBER "SYNTAX_NUMBER" "write a number without leading zeros and its prefix in lower case";
    PAYLOAD_PATTERN "SYNTAX_PAYLOAD_PATTERN" "show that the pattern ignores a value: `Some(_)` for `Some`";
    PRIV "SYNTAX_PRIV" "no `priv`: everything without `pub` is private";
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

/// The rules for what no method or module has any more. The program has an error until it gets the new
/// name.
const GONE: [&Rule; 5] = [BYTES, CHANNEL_SIZE, CLOCK_NAME, FIND_OPT, GET_OPT];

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
    /// Whether the new spelling has the same tree.
    pub(crate) same_tree: bool,
}

/// Parts of a text with their new text, in order.
pub(crate) type Edits = Vec<(Range<usize>, String)>;

/// The type of the elements of a new list, or of a new map, in the new text of an edit.
const ELEMENT: &str = "\u{1}";

/// The value for which an old spelling is one.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Want {
    List,
    /// A list, or what a `map`, a `filter` or a range gives.
    Pipeline,
    ListOrMap,
    NotMap,
    /// Nothing. Only the type of the elements is open.
    NewList,
    /// Nothing. Only the type of the map is open.
    NewMap,
}

/// A rule and the changes of the text for it.
pub(super) struct Note {
    rule: &'static Rule,
    edits: Edits,
    by_hand: bool,
    /// The expression whose value, or whose receiver, has to be what the rule wants.
    site: Option<(Range<usize>, Want)>,
    /// The type that a `let` needs for the new spelling of its value, or the one of a new map in a
    /// place without a type.
    place: Option<String>,
}

/// A text with its notes. Some of them need the types of the module.
pub(crate) struct Reading {
    /// The calls and index expressions in it have a span without a line, see `Parser::site`.
    pub module: Module,
    notes: Vec<Note>,
    file: usize,
    lines: Vec<usize>,
}

impl Reading {
    /// Reads `src`. Two files of one program need different numbers `file`.
    pub fn new(src: &str, file: usize) -> Result<Self, ParseError> {
        let starts = src.match_indices('\n').map(|(at, _)| at + 1);
        let lines: Vec<usize> = std::iter::once(0).chain(starts).collect();
        let mut parser = Parser::new(src)?;
        parser.source = Some(src.into());
        parser.file = file;
        let module = parser.parse_arrays(None).map_err(|mut e| {
            if e.span.line == 0 {
                e.span = place(src, &lines, e.span.start..e.span.end);
            }
            e
        })?;
        Ok(Self {
            module,
            notes: parser.spellings,
            file,
            lines,
        })
    }

    pub(crate) fn needs_types(&self) -> bool {
        self.notes.iter().any(|note| note.site.is_some())
    }

    /// Whether the text has calls that no method or module takes any more.
    pub(crate) fn has_gone(&self) -> bool {
        self.notes.iter().any(|note| GONE.contains(&note.rule))
    }

    /// The old spellings in `src`, which is the text of this. `sites` has the types of a module that
    /// `self.module` is a part of.
    pub fn spellings(&self, src: &str, sites: &Sites) -> Vec<Spelling> {
        let mut found: Vec<Spelling> = (self.notes.iter())
            .filter_map(|note| {
                let (edits, is_known) = match &note.site {
                    Some((at, want)) => {
                        let site = sites.get(&(self.file, at.start, at.end));
                        note.settle(*want, site)?
                    }
                    None => (note.edits.clone(), true),
                };
                note.render(src, &self.lines, edits, is_known && !note.by_hand)
            })
            .collect();
        found.sort_by_key(|s| (s.span.start, s.span.end, s.code));
        found
    }
}

/// The place of `range` in `src`, whose lines start at `lines`.
fn place(src: &str, lines: &[usize], range: Range<usize>) -> Span {
    let line = lines.partition_point(|&at| at <= range.start);
    Span {
        line,
        col: src[lines[line - 1]..range.start].chars().count() + 1,
        start: range.start,
        end: range.end,
    }
}

impl Spelling {
    /// Whether the program has an error until it gets the new spelling.
    pub(crate) fn is_gone(&self) -> bool {
        GONE.iter().any(|rule| rule.code == self.code)
    }
}

impl Note {
    fn new(rule: &'static Rule, edits: Edits) -> Self {
        Self {
            rule,
            edits,
            by_hand: false,
            site: None,
            place: None,
        }
    }

    fn at(&mut self, site: Range<usize>, want: Want) -> &mut Self {
        self.site = Some((site, want));
        self
    }

    /// Without `is_safe`, the new text could do something else.
    fn only_if(&mut self, is_safe: bool) {
        self.by_hand |= !is_safe;
    }

    /// The edits for a value that holds `site`, and whether they are known. None if the spelling is
    /// not an old one for it.
    fn settle(&self, want: Want, site: Option<&Option<Holds>>) -> Option<(Edits, bool)> {
        let fill = |mark: &str, text: &str| {
            let edits = self.edits.iter();
            edits
                .map(|(at, new)| (at.clone(), new.replace(mark, text)))
                .collect()
        };
        Some(match (want, site) {
            (Want::NewList, Some(Some(Holds::List(elem)))) => (fill(ELEMENT, elem), true),
            (Want::NewList, _) => (fill(ELEMENT, "u64"), true),
            (Want::NewMap, Some(Some(Holds::NewMap(ty)))) => (fill(ELEMENT, ty), true),
            (Want::NewMap, _) => (fill(ELEMENT, self.place.as_deref()?), true),
            // No code of the program, or an array.
            (_, None) => return None,
            (_, Some(None)) => (self.edits.clone(), false),
            (
                Want::List | Want::Pipeline | Want::ListOrMap | Want::NotMap,
                Some(Some(Holds::List(_))),
            )
            | (Want::Pipeline, Some(Some(Holds::Pipeline)))
            | (Want::ListOrMap, Some(Some(Holds::Map)))
            | (Want::NotMap, Some(Some(Holds::Pipeline | Holds::Other))) => {
                (self.edits.clone(), true)
            }
            _ => return None,
        })
    }

    fn render(&self, src: &str, lines: &[usize], edits: Edits, is_known: bool) -> Option<Spelling> {
        let span = place(src, lines, edits.first()?.0.start..edits.last()?.0.end);
        let (fix, edits) = is_known
            .then(|| Self::fix(edits, src, span))
            .flatten()
            .unzip();
        Some(Spelling {
            code: self.rule.code,
            message: self.rule.message,
            span,
            fix,
            edits: edits.unwrap_or_default(),
            same_tree: self.rule.same_tree,
        })
    }

    fn fix(mut edits: Edits, src: &str, span: Span) -> Option<(QuickFix, Edits)> {
        let mut replacement = String::new();
        let mut at = span.start;
        for (range, text) in &mut edits {
            replacement += src.get(at..range.start)?;
            keep_comments(src.get(range.clone())?, text)?;
            replacement += text;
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
        self.note(rule, edits);
    }

    fn note(&mut self, rule: &'static Rule, edits: Edits) -> &mut Note {
        self.spellings.push(Note::new(rule, edits));
        self.spellings.last_mut().expect("just added")
    }

    /// Notes an old spelling that no edit of its place can replace.
    pub(super) fn old_by_hand(&mut self, rule: &'static Rule, range: Range<usize>) {
        self.note(rule, vec![(range, String::new())]).only_if(false);
    }

    /// The span of the expression that started with token `first` and was just parsed. For a
    /// `Reading` it is the whole range, which no other expression of the program has, also not one
    /// that the parser makes up. Otherwise it is `span`.
    pub(super) fn site(&self, first: usize, span: Span) -> Span {
        if self.source.is_none() {
            return span;
        }
        Span {
            line: 0,
            col: self.file,
            start: self.start(first),
            end: self.end(self.pos - 1),
        }
    }

    fn start(&self, token: usize) -> usize {
        self.tokens[token].span.start
    }

    fn end(&self, token: usize) -> usize {
        self.tokens[token].span.end
    }

    /// The token that starts at the byte `at`.
    pub(super) fn token_at(&self, at: usize) -> Option<usize> {
        let found = self.tokens.binary_search_by_key(&at, |t| t.span.start);
        found.ok()
    }

    fn text(&self, range: Range<usize>) -> &str {
        let source = self.source.as_deref().unwrap_or_default();
        source.get(range).unwrap_or_default()
    }

    /// Whether these tokens are only one, or one pair of parentheses with what is in it.
    fn is_closed(&self, first: usize, last: usize) -> bool {
        let mut depth = 0;
        (first..=last).all(|at| {
            match self.tokens[at].kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => depth -= 1,
                _ => {}
            }
            depth > 0 || at == last
        })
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
        Some(Note::new(NUMBER, vec![edit]))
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
