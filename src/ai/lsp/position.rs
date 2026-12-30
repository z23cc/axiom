//! Positions of the protocol: a line and a count of UTF-16 units, both from 0. Everything else in
//! this folder uses byte offsets.

use crate::ast::Span;
use crate::lexer::{tokenize, Token, TokenKind};

pub(crate) struct LineIndex<'a> {
    src: &'a str,
    /// The offset of the start of each line.
    lines: Vec<usize>,
    tokens: Vec<Token>,
}

impl<'a> LineIndex<'a> {
    pub(crate) fn new(src: &'a str) -> Self {
        let starts = src.match_indices('\n').map(|(at, _)| at + 1);
        LineIndex {
            src,
            lines: std::iter::once(0).chain(starts).collect(),
            tokens: tokenize(src).unwrap_or_default(),
        }
    }

    /// The text of a line without its line break, and its offset.
    fn line(&self, line0: usize) -> Option<(usize, &'a str)> {
        let start = *self.lines.get(line0)?;
        let end = self.lines.get(line0 + 1).copied();
        let text = &self.src[start..end.unwrap_or(self.src.len())];
        Some((start, text.trim_end_matches(['\n', '\r'])))
    }

    /// The offset of a position. One after the end of its line means the end of the line, and one
    /// inside a character means the start of the character.
    pub(crate) fn offset(&self, line0: usize, utf16: usize) -> usize {
        let Some((start, text)) = self.line(line0) else {
            return self.src.len();
        };
        let mut units = 0;
        for (at, c) in text.char_indices() {
            units += c.len_utf16();
            if units > utf16 {
                return start + at;
            }
        }
        start + text.len()
    }

    /// The line and the UTF-16 column of an offset.
    pub(crate) fn position(&self, offset: usize) -> (usize, usize) {
        let mut offset = offset.min(self.src.len());
        while !self.src.is_char_boundary(offset) {
            offset -= 1;
        }
        let line0 = self.lines.partition_point(|start| *start <= offset) - 1;
        let before = &self.src[self.lines[line0]..offset];
        (line0, before.encode_utf16().count())
    }

    pub(crate) fn position_json(&self, offset: usize) -> String {
        let (line, character) = self.position(offset);
        format!("{{\"line\":{line},\"character\":{character}}}")
    }

    pub(crate) fn range(&self, start: usize, end: usize) -> String {
        format!(
            "{{\"start\":{},\"end\":{}}}",
            self.position_json(start),
            self.position_json(end)
        )
    }

    /// The range of the name that an item, a statement or an expression at `span` gives or uses.
    pub(crate) fn name_range(&self, span: Span, name: &str) -> String {
        let (start, end) = self.name(span, name).unwrap_or((span.start, span.end));
        self.range(start, end)
    }

    pub(crate) fn name(&self, span: Span, name: &str) -> Option<(usize, usize)> {
        let from = self
            .tokens
            .partition_point(|token| token.span.start < span.start);
        let named = |t: &&Token| matches!(&t.kind, TokenKind::Ident(s) if s == name);
        let token = self.tokens[from..].iter().find(named)?;
        Some((token.span.start, token.span.end))
    }

    /// The range of what a diagnostic at `line` and `col` of the lexer points to.
    pub(crate) fn diagnostic_range(&self, line: usize, col: usize) -> String {
        let here = |t: &&Token| t.span.line == line && t.span.col == col;
        match self.tokens.iter().find(here) {
            Some(token) => self.range(token.span.start, token.span.end),
            None => self.line_range(line),
        }
    }

    /// The text of `line`, which counts from 1.
    pub(crate) fn line_range(&self, line: usize) -> String {
        let (start, text) = self.line(line.saturating_sub(1)).unwrap_or_default();
        let indent = text.len() - text.trim_start().len();
        self.range(start + indent, start + text.len())
    }

    pub(crate) fn line_end(&self, line0: usize) -> usize {
        self.offset(line0, usize::MAX)
    }

    pub(crate) fn whole(&self) -> String {
        self.range(0, self.src.len())
    }
}

#[cfg(test)]
mod tests {
    use super::LineIndex;

    #[test]
    fn every_offset_survives_a_round_trip() {
        let src = "a é\r\n中文 😀x\n\n\"😀😀\" b";
        let index = LineIndex::new(src);
        for (at, c) in src.char_indices().filter(|(_, c)| !"\r\n".contains(*c)) {
            let (line, column) = index.position(at);
            assert_eq!(index.offset(line, column), at, "{c} at {at}");
        }
        assert_eq!(index.position(src.find('x').unwrap()), (1, 5));
        assert_eq!(index.offset(1, 4), src.find('😀').unwrap());
        assert_eq!(index.offset(0, 99), src.find('\r').unwrap());
        assert_eq!(index.offset(99, 0), src.len());
    }
}
