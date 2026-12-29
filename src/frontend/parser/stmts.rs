//! Block and statement parsing (`let`, assignments, `return`, `fail`, `if`, `while`, `for`, `par_for`, `parallel`, `spawn`, `arena`).

use super::{ParseError, Parser};
use crate::ast::*;
use crate::lexer::TokenKind;

impl Parser {
    pub(super) fn parse_block(&mut self) -> Result<Block, ParseError> {
        let span = self.expect(&TokenKind::LBrace, "'{'")?.span;
        let mut stmts = Vec::new();
        let mut tail = None;

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            match self.peek().kind {
                TokenKind::Let => stmts.push(self.parse_let()?),
                TokenKind::Return => stmts.push(self.parse_return()?),
                TokenKind::Fail => stmts.push(self.parse_fail()?),
                TokenKind::While => stmts.push(self.parse_while()?),
                TokenKind::For => stmts.push(self.parse_for_range()?),
                TokenKind::Break => {
                    let sp = self.bump().span;
                    self.expect(&TokenKind::Semi, "';'")?;
                    stmts.push(Stmt::Break(sp));
                }
                TokenKind::Continue => {
                    let sp = self.bump().span;
                    self.expect(&TokenKind::Semi, "';'")?;
                    stmts.push(Stmt::Continue(sp));
                }
                TokenKind::Ident(ref kw) if kw == "par_for" => stmts.push(self.parse_par_for()?),
                TokenKind::Ident(ref kw)
                    if kw == "parallel"
                        && self
                            .tokens
                            .get(self.pos + 1)
                            .is_some_and(|t| t.kind == TokenKind::LBrace) =>
                {
                    stmts.push(self.parse_parallel()?);
                }
                TokenKind::Ident(ref kw)
                    if kw == "spawn"
                        && self
                            .tokens
                            .get(self.pos + 1)
                            .is_some_and(|t| t.kind == TokenKind::LBrace) =>
                {
                    let sp = self.bump().span;
                    let body = self.parse_block()?;
                    stmts.push(Stmt::Spawn { body, span: sp });
                }
                TokenKind::Ident(ref kw)
                    if kw == "arena"
                        && self
                            .tokens
                            .get(self.pos + 1)
                            .is_some_and(|t| t.kind == TokenKind::LBrace) =>
                {
                    let sp = self.bump().span;
                    let body = self.parse_block()?;
                    stmts.push(Stmt::Arena { body, span: sp });
                }
                TokenKind::If => {
                    // If followed by RBrace at end of block with an else, treat as tail IfExpr;
                    // otherwise parse as statement.
                    let saved = self.pos;
                    let stmt = self.parse_if_stmt()?;
                    if self.check(&TokenKind::RBrace) {
                        if let Stmt::If {
                            cond,
                            then_blk,
                            else_blk: Some(eb),
                            span: ispan,
                        } = stmt
                        {
                            // If both branches have tails, treat as tail expression
                            if then_blk.tail.is_some() && eb.tail.is_some() {
                                tail = Some(Box::new(Expr::IfExpr {
                                    cond: Box::new(cond),
                                    then_blk,
                                    else_blk: eb,
                                    span: ispan,
                                }));
                                break;
                            } else {
                                stmts.push(Stmt::If {
                                    cond,
                                    then_blk,
                                    else_blk: Some(eb),
                                    span: ispan,
                                });
                            }
                        } else {
                            let _ = saved;
                            stmts.push(stmt);
                        }
                    } else {
                        stmts.push(stmt);
                    }
                }
                _ => {
                    let expr = self.parse_expr()?;
                    // Check assignment operator (`=`, `+=`, `-=`, `*=`, `/=`, `+%=`)
                    if matches!(
                        self.peek().kind,
                        TokenKind::Eq
                            | TokenKind::PlusEq
                            | TokenKind::MinusEq
                            | TokenKind::StarEq
                            | TokenKind::SlashEq
                            | TokenKind::PlusPctEq
                    ) {
                        let op_tok = self.bump();
                        let value = self.parse_expr()?;
                        self.expect(&TokenKind::Semi, "';'")?;
                        let (op, final_val) = match op_tok.kind {
                            TokenKind::Eq => (AssignOp::Assign, value),
                            TokenKind::PlusEq => (AssignOp::AddAssign, value),
                            TokenKind::MinusEq => (AssignOp::SubAssign, value),
                            TokenKind::StarEq => (
                                AssignOp::Assign,
                                Expr::Binary {
                                    op: BinOp::Mul,
                                    lhs: Box::new(expr.clone()),
                                    rhs: Box::new(value),
                                    span: op_tok.span,
                                },
                            ),
                            TokenKind::SlashEq => (
                                AssignOp::Assign,
                                Expr::Binary {
                                    op: BinOp::Div,
                                    lhs: Box::new(expr.clone()),
                                    rhs: Box::new(value),
                                    span: op_tok.span,
                                },
                            ),
                            TokenKind::PlusPctEq => (
                                AssignOp::Assign,
                                Expr::Binary {
                                    op: BinOp::WrapAdd,
                                    lhs: Box::new(expr.clone()),
                                    rhs: Box::new(value),
                                    span: op_tok.span,
                                },
                            ),
                            _ => unreachable!(),
                        };
                        let target = self.expr_to_lvalue(expr)?;
                        stmts.push(Stmt::Assign {
                            target,
                            op,
                            value: final_val,
                            span: op_tok.span,
                        });
                    } else if self.eat(&TokenKind::Semi) {
                        let es = expr.span();
                        stmts.push(Stmt::ExprStmt { expr, span: es });
                    } else if self.check(&TokenKind::RBrace) {
                        tail = Some(Box::new(expr));
                        break;
                    } else {
                        return Err(ParseError {
                            message: format!(
                                "expected ';' or '}}' after expression, found {:?}",
                                self.peek().kind
                            ),
                            span: self.peek().span,
                        });
                    }
                }
            }
        }

        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(Block { stmts, tail, span })
    }

    pub(super) fn expr_to_lvalue(&self, expr: Expr) -> Result<LValue, ParseError> {
        match expr {
            Expr::Var(name, span) => Ok(LValue::Var(name, span)),
            Expr::FieldAccess { expr, field, span } => match *expr {
                Expr::Var(base, _) => Ok(LValue::Field { base, field, span }),
                Expr::TableIndex { table, key, .. } => Ok(LValue::TableField {
                    table,
                    key,
                    field,
                    span,
                }),
                other => Err(ParseError {
                    message: "unsupported assignment target".into(),
                    span: other.span(),
                }),
            },
            Expr::TableIndex { table, key, span } => Ok(LValue::Index {
                base: table,
                index: key,
                span,
            }),
            other => Err(ParseError {
                message: "invalid assignment target".into(),
                span: other.span(),
            }),
        }
    }

    pub(super) fn parse_let(&mut self) -> Result<Stmt, ParseError> {
        let span = self.expect(&TokenKind::Let, "'let'")?.span;
        let mutable = self.eat(&TokenKind::Mut);
        let (name, _) = self.expect_ident("variable name")?;
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "'='")?;
        let value = self.parse_expr()?;
        self.expect(&TokenKind::Semi, "';'")?;
        Ok(Stmt::Let {
            mutable,
            name,
            ty,
            value,
            span,
        })
    }

    pub(super) fn parse_return(&mut self) -> Result<Stmt, ParseError> {
        let span = self.expect(&TokenKind::Return, "'return'")?.span;
        let value = if self.check(&TokenKind::Semi) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        self.expect(&TokenKind::Semi, "';'")?;
        Ok(Stmt::Return { value, span })
    }

    pub(super) fn parse_fail(&mut self) -> Result<Stmt, ParseError> {
        let span = self.expect(&TokenKind::Fail, "'fail'")?.span;
        let (err_name, _) = self.expect_ident("error name")?;
        let message = if self.eat(&TokenKind::LParen) {
            let m = self.parse_expr()?;
            self.expect(&TokenKind::RParen, "')'")?;
            Some(m)
        } else {
            None
        };
        self.expect(&TokenKind::Semi, "';'")?;
        Ok(Stmt::Fail {
            err_name,
            message,
            span,
        })
    }

    pub(super) fn parse_if_stmt(&mut self) -> Result<Stmt, ParseError> {
        let span = self.expect(&TokenKind::If, "'if'")?.span;
        let cond = self.parse_expr()?;
        let then_blk = self.parse_block()?;
        let else_blk = if self.eat(&TokenKind::Else) {
            if self.check(&TokenKind::If) {
                let nested = self.parse_if_stmt()?;
                let nspan = span;
                Some(Block {
                    stmts: vec![nested],
                    tail: None,
                    span: nspan,
                })
            } else {
                Some(self.parse_block()?)
            }
        } else {
            None
        };
        Ok(Stmt::If {
            cond,
            then_blk,
            else_blk,
            span,
        })
    }

    pub(super) fn parse_while(&mut self) -> Result<Stmt, ParseError> {
        let span = self.expect(&TokenKind::While, "'while'")?.span;
        let cond = self.parse_expr()?;
        let mut invariants = Vec::new();
        let mut decreases = None;
        loop {
            if self.eat(&TokenKind::Invariant) {
                invariants.extend(self.parse_clause_list()?);
            } else if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "decreases") {
                self.bump();
                if self.eat(&TokenKind::LBrace) {
                    decreases = Some(self.parse_expr()?);
                    let _ = self.eat(&TokenKind::Comma);
                    self.expect(&TokenKind::RBrace, "'}'")?;
                } else {
                    decreases = Some(self.parse_expr()?);
                }
            } else {
                break;
            }
        }
        let body = self.parse_block()?;
        Ok(Stmt::While {
            cond,
            invariants,
            decreases,
            body,
            span,
        })
    }

    pub(super) fn parse_for_range(&mut self) -> Result<Stmt, ParseError> {
        let span = self.expect(&TokenKind::For, "'for'")?.span;
        let (var, _) = self.expect_ident("loop variable")?;
        self.expect(&TokenKind::In, "'in'")?;
        let start = self.parse_expr()?;
        if self.eat(&TokenKind::DotDot) {
            let end = self.parse_expr()?;
            let body = self.parse_block()?;
            Ok(Stmt::ForRange {
                var,
                start,
                end,
                body,
                span,
            })
        } else {
            let body = self.parse_block()?;
            Ok(Stmt::ForIn {
                var,
                iter: start,
                body,
                span,
            })
        }
    }

    pub(super) fn parse_par_for(&mut self) -> Result<Stmt, ParseError> {
        let span = self.bump().span; // consume contextual `par_for`
        let (var, _) = self.expect_ident("parallel loop variable")?;
        self.expect(&TokenKind::In, "'in'")?;
        let start = self.parse_expr()?;
        self.expect(&TokenKind::DotDot, "'..'")?;
        let end = self.parse_expr()?;
        let reduce = if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "reduce") {
            self.bump();
            self.expect(&TokenKind::LParen, "'('")?;
            let op = match self.peek().kind {
                TokenKind::Plus => {
                    self.bump();
                    BinOp::Add
                }
                TokenKind::PlusPct => {
                    self.bump();
                    BinOp::WrapAdd
                }
                TokenKind::Caret => {
                    self.bump();
                    BinOp::BitXor
                }
                _ => {
                    return Err(ParseError {
                        span: self.peek().span,
                        message: "expected reduction operator '+', '+%', or '^' in `reduce(...)`"
                            .into(),
                    });
                }
            };
            self.expect(&TokenKind::Colon, "':'")?;
            let (acc, _) = self.expect_ident("reduction accumulator variable")?;
            self.expect(&TokenKind::RParen, "')'")?;
            Some((acc, op))
        } else {
            None
        };
        let body = self.parse_block()?;
        Ok(Stmt::ParFor {
            var,
            start,
            end,
            reduce,
            body,
            span,
        })
    }

    pub(super) fn parse_parallel(&mut self) -> Result<Stmt, ParseError> {
        let span = self.bump().span; // consume contextual `parallel`
        let body = self.parse_block()?;
        Ok(Stmt::Parallel { body, span })
    }
}
