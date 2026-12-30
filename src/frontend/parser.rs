use crate::ast::*;
use crate::lexer::{tokenize, Token, TokenKind};

#[derive(Debug, Clone)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

pub fn parse_module(src: &str) -> Result<Module, ParseError> {
    let tokens = tokenize(src).map_err(|e| ParseError {
        message: e.message,
        span: e.span,
    })?;
    let mut p = Parser {
        tokens,
        pos: 0,
        no_struct_lit: false,
    };
    p.parse_module()
}

pub fn parse_expr_str(src: &str) -> Result<Expr, ParseError> {
    let tokens = tokenize(src).map_err(|e| ParseError {
        message: e.message,
        span: e.span,
    })?;
    let mut p = Parser {
        tokens,
        pos: 0,
        no_struct_lit: false,
    };
    let expr = p.parse_expr()?;
    if !p.check(&TokenKind::Eof) {
        return Err(ParseError {
            message: format!("unexpected trailing token {:?}", p.peek().kind),
            span: p.peek().span,
        });
    }
    Ok(expr)
}

pub fn parse_block_str(src: &str) -> Result<Block, ParseError> {
    let tokens = tokenize(src).map_err(|e| ParseError {
        message: e.message,
        span: e.span,
    })?;
    let mut p = Parser {
        tokens,
        pos: 0,
        no_struct_lit: false,
    };
    let blk = p.parse_block()?;
    if !p.check(&TokenKind::Eof) {
        return Err(ParseError {
            message: format!("unexpected trailing token {:?}", p.peek().kind),
            span: p.peek().span,
        });
    }
    Ok(blk)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    no_struct_lit: bool,
}

impl Parser {
    fn with_struct_lit<T>(&mut self, allow: bool, f: impl FnOnce(&mut Self) -> T) -> T {
        let prev = self.no_struct_lit;
        self.no_struct_lit = !allow;
        let res = f(self);
        self.no_struct_lit = prev;
        res
    }

    pub(super) fn parse_expr_no_struct_lit(&mut self) -> Result<Expr, ParseError> {
        self.with_struct_lit(false, Self::parse_expr)
    }
    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_n(&self, n: usize) -> &Token {
        &self.tokens[(self.pos + n).min(self.tokens.len() - 1)]
    }

    fn bump(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        tok
    }

    fn check(&self, kind: &TokenKind) -> bool {
        &self.peek().kind == kind
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.check(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, label: &str) -> Result<Token, ParseError> {
        if self.check(kind) {
            Ok(self.bump())
        } else {
            Err(ParseError {
                message: format!("expected {}, found {:?}", label, self.peek().kind),
                span: self.peek().span,
            })
        }
    }

    fn expect_gt(&mut self) -> Result<(), ParseError> {
        if self.eat(&TokenKind::Gt) {
            return Ok(());
        }
        if self.check(&TokenKind::Shr) {
            // Split `>>` into two `>` tokens for nested generics like `Box<Option<u64>>`
            self.tokens[self.pos].kind = TokenKind::Gt;
            return Ok(());
        }
        Err(ParseError {
            message: format!("expected '>', found {:?}", self.peek().kind),
            span: self.peek().span,
        })
    }

    fn parse_type_params_opt(&mut self) -> Result<Vec<String>, ParseError> {
        let mut type_params = Vec::new();
        if self.eat(&TokenKind::Lt) {
            while !self.check(&TokenKind::Gt)
                && !self.check(&TokenKind::Shr)
                && !self.check(&TokenKind::Eof)
            {
                let (tp, _) = self.expect_ident("type parameter")?;
                type_params.push(tp);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect_gt()?;
        }
        Ok(type_params)
    }

    /// Speculatively parse `<T1, T2, ...>` only when followed by `{` or `.`
    /// (for generic struct literals, generic enum variants, and `Vec<Point>.new()`).
    fn try_parse_expr_type_args(&mut self) -> Option<String> {
        if !self.check(&TokenKind::Lt) {
            return None;
        }
        let saved_pos = self.pos;
        let saved_tokens = self.tokens[saved_pos..].to_vec();
        self.bump(); // consume `<`
        let mut args = Vec::new();
        loop {
            match self.parse_type() {
                Ok(t) => args.push(t),
                Err(_) => {
                    self.tokens.truncate(saved_pos);
                    self.tokens.extend(saved_tokens);
                    self.pos = saved_pos;
                    return None;
                }
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        if self.expect_gt().is_err() {
            self.tokens.truncate(saved_pos);
            self.tokens.extend(saved_tokens);
            self.pos = saved_pos;
            return None;
        }
        if self.check(&TokenKind::LBrace) || self.check(&TokenKind::Dot) {
            let joined = args
                .iter()
                .map(|t| t.display())
                .collect::<Vec<_>>()
                .join(",");
            Some(joined)
        } else {
            self.tokens.truncate(saved_pos);
            self.tokens.extend(saved_tokens);
            self.pos = saved_pos;
            None
        }
    }

    fn expect_ident(&mut self, label: &str) -> Result<(String, Span), ParseError> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Ident(s) => {
                self.bump();
                Ok((s, tok.span))
            }
            _ => Err(ParseError {
                message: format!("expected {}, found {:?}", label, tok.kind),
                span: tok.span,
            }),
        }
    }

    fn parse_tier_opt(&mut self) -> Result<Tier, ParseError> {
        if let TokenKind::AtIdent(name) = self.peek().kind.clone() {
            let span = self.bump().span;
            match name.as_str() {
                "server" => Ok(Tier::Server),
                "client" => Ok(Tier::Client),
                "edge" => Ok(Tier::Edge),
                "gpu" => Ok(Tier::Gpu),
                _ => Err(ParseError {
                    message: format!("unknown tier annotation '@{}'", name),
                    span,
                }),
            }
        } else {
            Ok(Tier::Shared)
        }
    }
}

mod exprs;
mod items;
mod stmts;
mod types;

#[cfg(test)]
mod tests;
