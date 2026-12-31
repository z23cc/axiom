use super::{ParseError, Parser};
use crate::ast::Span;

#[derive(Debug, Clone)]
pub struct QuickFix {
    pub span: Span,
    pub replacement: String,
}

impl QuickFix {
    pub fn insert(mut span: Span, text: &str) -> Self {
        span.end = span.start;
        Self {
            span,
            replacement: text.into(),
        }
    }

    pub fn json(&self) -> serde_json::Value {
        let Span {
            line,
            col,
            start,
            end,
        } = self.span;
        serde_json::json!({"span":{"line":line,"col":col,"start":start,"end":end},
            "replacement":self.replacement,"machine_applicable":true})
    }
}

// Replay only for a grouping diagnostic. Record the first subtree completed
// immediately before or at the conflicting operator, using Axiom precedence.
pub(super) struct Grouping {
    pub at: usize,
    pub range: Option<Span>,
}

pub(crate) fn syntax_fix(src: &str, error: &ParseError) -> Option<QuickFix> {
    let span = error.span;
    let message = &error.message;
    if message.starts_with("value constructors require 'new'") {
        return Some(QuickFix::insert(span, "new "));
    }
    if message.ends_with(" for the numeric limit") {
        let ty = src.get(span.start..span.end)?;
        if matches!(ty, "u64" | "i64") {
            return Some(QuickFix {
                span,
                replacement: ty.to_ascii_uppercase(),
            });
        }
    }
    if message.starts_with("expected ';', found")
        || message.starts_with("expected ';' or '}' after expression")
    {
        // The error points at the next token. Keep comments and newlines
        // after the statement, including a trailing line comment.
        let previous = crate::lexer::tokenize(src)
            .ok()?
            .into_iter()
            .rev()
            .find(|t| t.span.start < span.start)?
            .span;
        let mut at = previous;
        for ch in src.get(previous.start..previous.end)?.chars() {
            if ch == '\n' {
                at.line += 1;
                at.col = 1;
            } else {
                at.col += 1;
            }
        }
        at.start = previous.end;
        return Some(QuickFix::insert(at, ";"));
    }
    if message.starts_with("use parentheses to group") {
        let mut parser = Parser::new(src).ok()?;
        parser.grouping = Some(Grouping {
            at: span.start,
            range: None,
        });
        let _ = parser.parse_module(None);
        let span = parser.grouping?.range?;
        let expr = src.get(span.start..span.end)?;
        return Some(QuickFix {
            span,
            replacement: format!("({expr})"),
        });
    }
    None
}
