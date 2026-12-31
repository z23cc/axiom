//! Layout of source text. Works on the tokens and comments of the text, never on the AST, so every
//! token and every comment stays as the user wrote it.

use crate::ast::{Module, Span};
use crate::lexer::{tokenize, Token, TokenKind};
use crate::parser::{parse_module, parse_with_tokens, ParseError};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/// The comments of `src` in order, without the spaces at the end of their lines.
pub fn comments(src: &str) -> Result<Vec<String>, ParseError> {
    let tokens = tokenize(src).map_err(|e| ParseError {
        message: e.message,
        span: e.span,
    })?;
    Ok(pieces(src, tokens)?
        .into_iter()
        .filter(|p| p.token.is_none())
        .map(|p| normal_comment(p.text))
        .collect())
}

fn normal_comment(text: &str) -> String {
    text.lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether two modules are the same program. Positions do not count, and neither do the numbers in
/// the names that the parser makes up (`__tup_5`), because a part of a function can have moved behind
/// another one that has such names. Writers refuse ambiguous user identifiers (`pieces`).
pub fn same_program(a: &Module, b: &Module) -> bool {
    same_meaning(a, b)
}

/// `same_program` for a part of a program.
pub(crate) fn same_meaning<T: Hash>(a: &T, b: &T) -> bool {
    Fingerprint::of(a) == Fingerprint::of(b)
}

/// Everything that `Hash` reads from a value, which is every part of it except the positions.
#[derive(Default)]
struct Fingerprint {
    bytes: Vec<u8>,
    made_up: HashMap<Vec<u8>, usize>,
}

impl Fingerprint {
    fn of(value: &impl Hash) -> Vec<u8> {
        let mut fingerprint = Fingerprint::default();
        value.hash(&mut fingerprint);
        fingerprint.bytes
    }
}

/// The start of a name that the parser makes up, up to the number in it.
fn made_up_prefix(name: &[u8]) -> Option<&'static str> {
    const PREFIXES: [&str; 8] = [
        "__tup_",
        "__map_lit_",
        "__map_",
        "__mk_",
        "__mv_",
        "__mi_",
        "__ei_",
        "__ev_",
    ];
    PREFIXES
        .into_iter()
        .chain(crate::ast::TUPLE_BINDINGS.map(|(_, prefix)| prefix))
        .find(|prefix| {
            name.strip_prefix(prefix.as_bytes()).is_some_and(|rest| {
                rest.first().is_some_and(u8::is_ascii_digit)
                    && rest.iter().all(|b| b.is_ascii_digit() || *b == b'_')
            })
        })
}

/// The highest number in the texts of the user that `made_up_prefix` takes for names of the parser.
pub(crate) fn made_up_number(token: &TokenKind) -> Option<u64> {
    let (TokenKind::Ident(text) | TokenKind::Str(text)) = token else {
        return None;
    };
    // The parser asks this for each token.
    if !text.contains("__") {
        return None;
    }
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter_map(|word| {
            let number = &word[made_up_prefix(word.as_bytes())?.len()..];
            let number = number.split('_').next()?.parse::<u32>();
            // The parser never counts so far.
            Some(number.map_or(0, u64::from))
        })
        .max()
}

impl Hasher for Fingerprint {
    fn finish(&self) -> u64 {
        0
    }

    fn write(&mut self, bytes: &[u8]) {
        let Some(prefix) = made_up_prefix(bytes) else {
            self.bytes.extend_from_slice(bytes);
            return;
        };
        let next = self.made_up.len();
        let nth = *self.made_up.entry(bytes.to_vec()).or_insert(next);
        self.bytes
            .extend_from_slice(format!("{prefix}#{nth}").as_bytes());
    }

    // Numbers do not go through `write`, which only sees text.
    fn write_u8(&mut self, n: u8) {
        self.bytes.push(n);
    }

    fn write_u32(&mut self, n: u32) {
        self.bytes.extend_from_slice(&n.to_le_bytes());
    }

    fn write_u64(&mut self, n: u64) {
        self.bytes.extend_from_slice(&n.to_le_bytes());
    }

    fn write_u128(&mut self, n: u128) {
        self.bytes.extend_from_slice(&n.to_le_bytes());
    }

    fn write_usize(&mut self, n: usize) {
        self.bytes.extend_from_slice(&n.to_le_bytes());
    }
}

/// A token, or a comment if `token` is `None`.
struct Piece<'a> {
    token: Option<TokenKind>,
    text: &'a str,
    /// The spaces and line breaks in front of it.
    gap: &'a str,
}

impl Piece<'_> {
    fn is(&self, kind: &TokenKind) -> bool {
        self.token.as_ref() == Some(kind)
    }

    fn opens(&self) -> bool {
        matches!(
            self.token,
            Some(TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket)
        )
    }

    fn closes(&self) -> bool {
        matches!(
            self.token,
            Some(TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket)
        )
    }
}

/// Transform code inside a decoded format string, preserving literal segments.
fn map_holes(raw: &str, mut map: impl FnMut(&str) -> String) -> String {
    let chars: Vec<_> = raw.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '{' {
            out.push(chars[i]);
            i += 1;
        } else if chars.get(i + 1) == Some(&'{') {
            out.push_str("{{");
            i += 2;
        } else {
            let start = i + 1;
            i = crate::lexer::interpolation_end(&chars, start);
            out.push('{');
            out.push_str(&map(&chars[start..i].iter().collect::<String>()));
        }
    }
    out
}

/// Replace names in a printed expression without touching its quoted text.
pub(crate) fn rename_expr(text: &str, rename: &mut impl FnMut(&str) -> Option<String>) -> String {
    let Ok(tokens) = tokenize(text) else {
        return text.to_owned();
    };
    let mut out = String::new();
    let mut at = 0;
    let mut prefix = None;
    for Token { kind, span } in tokens {
        let replacement = match &kind {
            TokenKind::Ident(name) => rename(name),
            TokenKind::Str(raw) if prefix == Some(span.start) => {
                Some(super::quote(&map_holes(raw, |expr| {
                    rename_expr(expr, rename)
                })))
            }
            _ => None,
        };
        prefix = matches!(&kind, TokenKind::Ident(name) if name == "f").then_some(span.end);
        if let Some(name) = replacement {
            out.push_str(&text[at..span.start]);
            out.push_str(&name);
            at = span.end;
        }
    }
    out.push_str(&text[at..]);
    out
}

fn ambiguous_name(kind: &TokenKind, formatted: bool) -> bool {
    match kind {
        TokenKind::Ident(_) => made_up_number(kind).is_some(),
        TokenKind::Str(raw) if formatted && raw.contains("__") => {
            let mut found = false;
            map_holes(raw, |expr| {
                rename_expr(expr, &mut |name| {
                    found |= made_up_prefix(name.as_bytes()).is_some();
                    None
                })
            });
            found
        }
        _ => false,
    }
}

fn pieces(src: &str, tokens: Vec<Token>) -> Result<Vec<Piece<'_>>, ParseError> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut at = 0;
    let mut prefix = None;
    for Token { kind, span } in tokens {
        let formatted = prefix == Some(span.start);
        prefix = matches!(&kind, TokenKind::Ident(name) if name == "f").then_some(span.end);
        if ambiguous_name(&kind, formatted) {
            return Err(ParseError {
                message: format!(
                    "`{}` looks like a name that the compiler makes up",
                    &src[span.start..span.end]
                ),
                span,
            });
        }
        let gap = loop {
            let rest = &src[at..span.start];
            let (gap, rest) = rest.split_at(rest.len() - rest.trim_start().len());
            if rest.is_empty() {
                break gap;
            }
            let len = if rest.starts_with("//") {
                rest.find('\n').unwrap_or(rest.len())
            } else {
                rest[2..].find("*/").ok_or_else(|| ParseError {
                    message: "a comment without `*/` in front of this".into(),
                    span,
                })? + 4
            };
            out.push(Piece {
                token: None,
                text: rest[..len].trim_end(),
                gap,
            });
            at += gap.len() + len;
        };
        if kind != TokenKind::Eof {
            out.push(Piece {
                token: Some(kind),
                text: &src[span.start..span.end],
                gap,
            });
        }
        at = span.end;
    }
    Ok(out)
}

/// `src` with one style of indentation, spacing and blank lines. Line breaks stay where they are.
pub fn format_source(src: &str) -> Result<String, ParseError> {
    let (module, tokens) = parse_with_tokens(src)?;
    let pieces = pieces(src, tokens)?;
    let mut out = String::with_capacity(src.len());
    // The indentation of the line that has the bracket, for each open bracket.
    let mut open: Vec<(usize, bool)> = Vec::new();
    let mut line = 0usize;
    for (at, piece) in pieces.iter().enumerate() {
        let before = at.checked_sub(1).map(|i| &pieces[i]);
        let newlines = piece.gap.matches('\n').count();
        let starts_line = before.is_none() || newlines > 0;
        if starts_line {
            let code = pieces[at..].iter().find(|p| p.token.is_some());
            let previous = pieces[..at].iter().rev().find(|p| p.token.is_some());
            line = match code {
                Some(code) if piece.closes() || !code.closes() => {
                    let closers = pieces[at..].iter().take_while(|p| p.closes()).count();
                    let depth = open.len().saturating_sub(closers);
                    match open.get(depth) {
                        Some((indent, _)) => *indent,
                        None => {
                            let base = open.last().map_or(0, |(indent, _)| indent + 1);
                            let in_block = open.last().is_none_or(|(_, brace)| *brace);
                            base + usize::from(continues(previous, code, in_block))
                        }
                    }
                }
                _ => open.last().map_or(0, |(indent, _)| indent + 1),
            };
            if let Some(before) = before {
                out.push('\n');
                if newlines > 1 && !before.opens() && !piece.closes() {
                    out.push('\n');
                }
            }
            out.push_str(&"    ".repeat(line));
        } else if let Some(before) = before {
            out.push_str(space(before, piece));
        }
        out.push_str(piece.text);
        if piece.opens() {
            open.push((line, piece.is(&TokenKind::LBrace)));
        } else if piece.closes() {
            open.pop();
        }
    }
    out.push('\n');
    if !same_program(&parse_module(&out)?, &module) {
        return Err(ParseError {
            message: "the formatter cannot keep the meaning of this program".into(),
            span: Span {
                line: 1,
                col: 1,
                start: 0,
                end: 0,
            },
        });
    }
    Ok(out)
}

/// Whether a line that starts with `code` goes on with what `previous` left open.
fn continues(previous: Option<&Piece>, code: &Piece, in_block: bool) -> bool {
    use TokenKind::*;
    let Some(previous) = previous.and_then(|p| p.token.as_ref()) else {
        return false;
    };
    let word =
        |kind: &TokenKind, words: &[&str]| matches!(kind, Ident(w) if words.contains(&w.as_str()));
    match &code.token {
        Some(LBrace | Else) => false,
        Some(Uses | Fails | Requires | Ensures | Invariant | Dot | Arrow) => true,
        Some(kind) if word(kind, &["decreases", "where"]) => true,
        Some(
            Module | Import | Struct | Table | Durable | Typestate | Enum | Effect | Test | Extern
            | Fn | Reactive,
        ) if in_block => false,
        Some(kind)
            if in_block
                && (matches!(kind, AtIdent(_))
                    || word(kind, &["pub", "priv", "type", "trait", "impl", "pure"])) =>
        {
            false
        }
        _ => !matches!(
            previous,
            Semi | Comma | LBrace | RBrace | LParen | LBracket | AtIdent(_)
        ),
    }
}

/// The space between two pieces on one line.
fn space<'a>(before: &Piece, piece: &Piece<'a>) -> &'a str {
    use TokenKind::*;
    if piece.token.is_none() {
        // Comments at the ends of lines are often in one column.
        return piece.gap;
    }
    if matches!(piece.token, Some(Comma | Semi)) {
        return "";
    }
    let spaced = |p: &Piece| {
        matches!(
            p.token,
            Some(
                Eq | PlusEq
                    | MinusEq
                    | StarEq
                    | SlashEq
                    | PlusPctEq
                    | EqEq
                    | BangEq
                    | Le
                    | Ge
                    | AndAnd
                    | Arrow
                    | FatArrow
            )
        )
    };
    let braces = (before.is(&LBrace), piece.is(&RBrace));
    let wide = match braces {
        (true, true) => false,
        (true, false) | (false, true) => true,
        _ => spaced(before) || spaced(piece) || matches!(before.token, Some(Comma | Colon)),
    };
    if wide || !piece.gap.is_empty() {
        " "
    } else {
        ""
    }
}
