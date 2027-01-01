//! Precedence-climbing expression, pattern, `match`, `handle`, and format-string parsing.

use super::{DistinctNames, ParseError, Parser, spellings};
use crate::ast::*;
use crate::lexer::TokenKind;
use crate::opt::shorthand;

fn binary_op(token: &TokenKind) -> Option<BinOp> {
    Some(match token {
        TokenKind::OrOr => BinOp::Or,
        TokenKind::AndAnd => BinOp::And,
        TokenKind::Pipe => BinOp::BitOr,
        TokenKind::Caret => BinOp::BitXor,
        TokenKind::Amp => BinOp::BitAnd,
        TokenKind::EqEq => BinOp::Eq,
        TokenKind::BangEq => BinOp::Ne,
        TokenKind::Lt => BinOp::Lt,
        TokenKind::Le => BinOp::Le,
        TokenKind::Gt => BinOp::Gt,
        TokenKind::Ge => BinOp::Ge,
        TokenKind::Shl => BinOp::Shl,
        TokenKind::Shr => BinOp::Shr,
        TokenKind::Plus => BinOp::Add,
        TokenKind::Minus => BinOp::Sub,
        TokenKind::PlusPct => BinOp::WrapAdd,
        TokenKind::MinusPct => BinOp::WrapSub,
        TokenKind::Star => BinOp::Mul,
        TokenKind::StarPct => BinOp::WrapMul,
        TokenKind::Slash => BinOp::Div,
        TokenKind::Percent => BinOp::Mod,
        _ => return None,
    })
}

#[derive(Default)]
struct OperatorChain {
    logical: Option<BinOp>,
    operand: Option<BinOp>,
    arithmetic: Option<BinOp>,
}

impl Parser {
    pub(super) fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        self.nested(|p| p.parse_binary(0, &mut OperatorChain::default()))
    }

    /// Parses an expression of the operators that bind at least as tightly as `min`.
    fn parse_binary(&mut self, min: u8, chain: &mut OperatorChain) -> Result<Expr, ParseError> {
        let outer = std::mem::take(&mut self.height);
        let start = self.pos;
        let mut lhs = self.parse_unary()?;
        // Grouping and named constants disappear in the AST. Only a bare
        // numeric token after '-' counts as a negative literal here.
        if matches!(self.tokens[start].kind, TokenKind::Minus)
            && !(self.pos == start + 2
                && matches!(
                    self.tokens[start + 1].kind,
                    TokenKind::Int(_) | TokenKind::Float(_)
                ))
        {
            let previous = chain.operand.filter(|op| op.is_bitwise());
            let next = binary_op(&self.peek().kind).filter(|op| op.is_bitwise());
            if let Some(op) = previous.or(next) {
                if let Some(group) = self
                    .grouping
                    .as_mut()
                    .filter(|g| g.at == self.tokens[start].span.start)
                {
                    let mut range = self.tokens[start].span;
                    range.end = self.tokens[self.pos - 1].span.end;
                    group.range = Some(range);
                }
                return Err(ParseError {
                    span: self.tokens[start].span,
                    message: format!(
                        "use parentheses to group unary '-' when mixing it with bitwise '{}'",
                        op.as_str()
                    ),
                });
            }
        }
        while let Some(op) = binary_op(&self.peek().kind).filter(|op| op.level() >= min) {
            let operator = self.peek().span.start;
            if self.grouping.as_ref().is_some_and(|g| g.at == operator) {
                *chain = OperatorChain::default();
            }
            // Precedence recursion shares a chain. Parentheses start a new parse_expr.
            if matches!(op, BinOp::And | BinOp::Or) {
                if chain.logical.is_some_and(|first| first != op) {
                    return Err(ParseError {
                        span: self.peek().span,
                        message: "use parentheses to group '&&' and '||': choose which condition to evaluate as a unit".into(),
                    });
                }
                chain.logical = Some(op);
                chain.operand = None;
                chain.arithmetic = None;
            } else {
                if let Some(first) = chain.operand {
                    if first.is_comparison() && op.is_comparison() {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: format!(
                                "chained comparisons '{}' and '{}': join separate comparisons with '&&' or use parentheses to compare a boolean result",
                                first.as_str(),
                                op.as_str()
                            ),
                        });
                    }
                    if first != op && (first.is_bitwise() || op.is_bitwise()) {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: format!(
                                "use parentheses to group '{}' and '{}' when mixing a bitwise operator with another operator",
                                first.as_str(),
                                op.as_str()
                            ),
                        });
                    }
                }
                if op.is_comparison() {
                    chain.arithmetic = None;
                } else if !op.is_bitwise() {
                    if let Some(first) = chain.arithmetic
                        && first.is_wrapping() != op.is_wrapping()
                    {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: format!(
                                "use parentheses to group '{}' and '{}' when mixing wrapping and checked arithmetic",
                                first.as_str(),
                                op.as_str()
                            ),
                        });
                    }
                    chain.arithmetic = Some(op);
                }
                // Keep the comparison across arithmetic in its right operand.
                if chain.operand.is_none() || op.is_comparison() {
                    chain.operand = Some(op);
                }
            }
            self.bump();
            let rhs = self.parse_binary(op.level() + 1, chain)?;
            self.bool_compare(op, &lhs, start, &rhs);
            if let Some(group) = &mut self.grouping
                && group.range.is_none()
                && (group.at == operator || group.at == self.tokens[self.pos].span.start)
            {
                let mut range = self.tokens[start].span;
                range.end = self.tokens[self.pos - 1].span.end;
                group.range = Some(range);
            }
            self.grow()?;
            let span = lhs.span();
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        self.height = self.height.max(outer);
        Ok(lhs)
    }

    pub(super) fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        match self.peek().kind {
            TokenKind::Minus => {
                let span = self.bump().span;
                let expr = self.nested(Self::parse_unary)?;
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(expr),
                    span,
                })
            }
            TokenKind::Bang => {
                let span = self.bump().span;
                let expr = self.nested(Self::parse_unary)?;
                Ok(Expr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(expr),
                    span,
                })
            }
            _ => self.parse_postfix(),
        }
    }

    pub(super) fn parse_postfix(&mut self) -> Result<Expr, ParseError> {
        let first = self.pos;
        let mut expr = self.parse_primary()?;
        loop {
            if matches!(
                self.peek().kind,
                TokenKind::Dot | TokenKind::LBracket | TokenKind::Question
            ) {
                self.grow()?;
            }
            if self.eat(&TokenKind::Dot) {
                if let TokenKind::Int(idx) = self.peek().kind
                    && idx >= 0
                {
                    let ispan = self.bump().span;
                    expr = Expr::FieldAccess {
                        expr: Box::new(expr),
                        field: format!("_{}", idx),
                        span: ispan,
                    };
                    continue;
                }
                let (field, fspan) = self.expect_ident("field or method name")?;
                if matches!(field.as_str(), "_0" | "_1" | "_2" | "_3")
                    && !self.check(&TokenKind::LParen)
                {
                    let start = fspan.start;
                    self.old(spellings::TUPLE_FIELD, [(start..start + 1, "")]);
                }
                if let Expr::Var(ref base_name, bspan) = expr {
                    match (base_name.as_str(), field.as_str()) {
                        ("u64" | "i64", "MAX" | "MIN") => {
                            return Err(ParseError {
                                span: bspan,
                                message: format!(
                                    "use {}.{field} for the numeric limit",
                                    base_name.to_ascii_uppercase()
                                ),
                            });
                        }
                        ("U64", "MAX") => {
                            expr = Expr::IntLit(u64::MAX as i128, bspan);
                            continue;
                        }
                        ("U64", "MIN") => {
                            expr = Expr::IntLit(0, bspan);
                            continue;
                        }
                        ("I64", "MAX") => {
                            expr = Expr::IntLit(i64::MAX as i128, bspan);
                            continue;
                        }
                        ("I64", "MIN") => {
                            expr = Expr::IntLit(i64::MIN as i128, bspan);
                            continue;
                        }
                        _ => {}
                    }
                }
                // Only a unit variant can be constructed without new.
                if let Expr::Var(ref base_name, bspan) = expr {
                    let upper_field = field.starts_with(char::is_uppercase);
                    if is_type_name(base_name) && upper_field && !self.check(&TokenKind::LParen) {
                        self.reject_implicit_constructor(bspan)?;
                        self.option_value(base_name, &field, &[], first, self.pos - 1);
                        expr = Expr::VariantLit {
                            typestate: base_name.clone(),
                            variant: field,
                            fields: Vec::new(),
                            span: bspan,
                        };
                        continue;
                    }
                    if self.check(&TokenKind::LParen) {
                        let open = self.here();
                        let args = self.parse_call_args()?;
                        if (base_name.as_str(), field.as_str()) == ("Range", "new")
                            && let [lo, hi] = args.as_slice()
                            && (lo.mode, hi.mode) == (ParamMode::Read, ParamMode::Read)
                        {
                            self.old_range(bspan.start, open, hi.span.start);
                        }
                        expr = Expr::MethodCall {
                            receiver: base_name.clone(),
                            method: field,
                            args,
                            span: self.site(first, bspan),
                        };
                        self.call_spellings(&expr, first);
                        mark_option_read(&mut expr);
                        continue;
                    }
                }
                if self.check(&TokenKind::LParen) {
                    let rspan = expr.span();
                    let args = self.parse_call_args()?;
                    expr = Expr::MethodCallExpr {
                        receiver: Box::new(expr),
                        method: field,
                        args,
                        span: self.site(first, rspan),
                    };
                    self.call_spellings(&expr, first);
                    mark_option_read(&mut expr);
                    continue;
                }
                expr = Expr::FieldAccess {
                    expr: Box::new(expr),
                    field,
                    span: fspan,
                };
            } else if self.check(&TokenKind::LBracket) {
                let span = self.bump().span;
                let key = self.with_struct_lit(true, Self::parse_expr)?;
                self.expect(&TokenKind::RBracket, "']'")?;
                if let Expr::Var(table, tspan) = expr {
                    expr = Expr::TableIndex {
                        table,
                        key: Box::new(key),
                        span: self.site(first, tspan),
                    };
                } else {
                    expr = Expr::MethodCallExpr {
                        receiver: Box::new(expr),
                        method: "$index".into(),
                        args: vec![CallArg::read(key)],
                        span: self.site(first, span),
                    };
                }
                self.call_spellings(&expr, first);
            } else if self.check(&TokenKind::Question) {
                let qspan = self.bump().span;
                expr = Expr::Try {
                    expr: Box::new(expr),
                    span: qspan,
                };
            } else {
                break;
            }
        }
        Ok(expr)
    }

    pub(super) fn parse_call_args(&mut self) -> Result<Vec<CallArg>, ParseError> {
        self.with_struct_lit(true, |p| {
            p.expect(&TokenKind::LParen, "'('")?;
            let mut args = Vec::new();
            while !p.check(&TokenKind::RParen) && !p.check(&TokenKind::Eof) {
                let aspan = p.peek().span;
                let mode = if p.eat(&TokenKind::Mut) {
                    ParamMode::Mut
                } else if p.eat(&TokenKind::Take) {
                    ParamMode::Take
                } else {
                    ParamMode::Read
                };
                let expr = p.parse_expr()?;
                args.push(CallArg {
                    mode,
                    expr,
                    span: aspan,
                });
                if !p.eat(&TokenKind::Comma) {
                    break;
                }
            }
            p.expect(&TokenKind::RParen, "')'")?;
            Ok(args)
        })
    }

    /// The fields of a literal for the type `name`. It starts at `start`.
    fn parse_struct_field_inits(
        &mut self,
        start: usize,
        name: &str,
    ) -> Result<Vec<(String, Expr)>, ParseError> {
        self.with_struct_lit(true, |p| {
            p.expect(&TokenKind::LBrace, "'{'")?;
            let mut fields = Vec::new();
            let mut tuple = Vec::new();
            while !p.check(&TokenKind::RBrace) && !p.check(&TokenKind::Eof) {
                let (fname, fspan) = p.expect_ident("field name")?;
                let val = if p.eat(&TokenKind::Colon) {
                    let first = p.pos;
                    if fname == format!("_{}", tuple.len()) {
                        let before = if tuple.is_empty() { start } else { fspan.start };
                        let open = if tuple.is_empty() { "(" } else { "" };
                        tuple.push((before..p.here(), open.to_string()));
                    }
                    let val = p.parse_expr()?;
                    if p.pos == first + 1 && matches!(&val, Expr::Var(v, _) if *v == fname) {
                        let end = p.consumed_end();
                        p.old(spellings::FIELD_INIT, [(fspan.end..end, "")]);
                    }
                    val
                } else {
                    Expr::Var(fname.clone(), fspan)
                };
                fields.push((fname, val));
                let end = p.consumed_end();
                let more = p.eat(&TokenKind::Comma);
                if p.check(&TokenKind::RBrace) {
                    tuple.push((end..p.peek().span.end, ")".into()));
                }
                if !more {
                    break;
                }
            }
            p.expect(&TokenKind::RBrace, "'}'")?;
            if (2..=4).contains(&fields.len())
                && tuple.len() == fields.len() + 1
                && name == format!("Tuple{}", fields.len())
            {
                p.old_parts(spellings::TUPLE_VALUE, tuple);
            }
            Ok(fields)
        })
    }

    fn constructor_type(&mut self, name: String) -> String {
        match self.try_parse_expr_type_args() {
            None => name,
            // A literal must distinguish explicit defaults from an inferred Map.
            Some(args) if name == "Map" && self.check(&TokenKind::LBrace) => {
                format!("Map<{args}>")
            }
            Some(args)
                if matches!(
                    (name.as_str(), args.as_str()),
                    ("Channel" | "Vec", "u64") | ("Map", "u64,u64")
                ) =>
            {
                name
            }
            Some(args) => format!("{name}<{args}>"),
        }
    }

    // A bare variable named new can end an arm just before the next pattern.
    // Commit to a constructor only after seeing its opening brace.
    fn constructor_head(&mut self) -> Option<(String, Option<String>, Span)> {
        let span = self.peek().span;
        let name = self.parse_path("constructor type").ok()?;
        let name = self.constructor_type(name);
        let variant = if self.eat(&TokenKind::Dot) {
            Some(self.expect_ident("variant").ok()?.0)
        } else {
            None
        };
        self.check(&TokenKind::LBrace)
            .then_some((name, variant, span))
    }

    pub(super) fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Int(v) => {
                self.bump();
                Ok(Expr::IntLit(v, tok.span))
            }
            TokenKind::Float(bits) => {
                self.bump();
                Ok(Expr::FloatLit(bits, tok.span))
            }
            TokenKind::Handle => self.parse_handle(),
            TokenKind::True => {
                self.bump();
                Ok(Expr::BoolLit(true, tok.span))
            }
            TokenKind::False => {
                self.bump();
                Ok(Expr::BoolLit(false, tok.span))
            }
            TokenKind::Str(s) => {
                self.bump();
                Ok(Expr::StrLit(s, tok.span))
            }
            TokenKind::Question => {
                self.bump();
                let name = if let TokenKind::Ident(n) = self.peek().kind.clone() {
                    // Only attach name if directly adjacent (no space) so `?hole` works
                    if self.peek().span.start == tok.span.end {
                        self.bump();
                        Some(n)
                    } else {
                        None
                    }
                } else {
                    None
                };
                Ok(Expr::Hole {
                    name,
                    span: tok.span,
                })
            }
            TokenKind::Old => {
                self.bump();
                self.expect(&TokenKind::LParen, "'('")?;
                let inner = self.parse_expr()?;
                self.expect(&TokenKind::RParen, "')'")?;
                Ok(Expr::Old(Box::new(inner), tok.span))
            }
            TokenKind::Audit => {
                self.bump();
                self.expect(&TokenKind::Declassify, "'declassify'")?;
                self.expect(&TokenKind::LParen, "'('")?;
                let inner = self.parse_expr()?;
                self.expect(&TokenKind::RParen, "')'")?;
                Ok(Expr::Declassify {
                    expr: Box::new(inner),
                    span: tok.span,
                })
            }
            TokenKind::Sanitize => {
                self.bump();
                self.expect(&TokenKind::LParen, "'('")?;
                let inner = self.parse_expr()?;
                self.expect(&TokenKind::RParen, "')'")?;
                Ok(Expr::Sanitize {
                    expr: Box::new(inner),
                    span: tok.span,
                })
            }
            TokenKind::AtIdent(_) => {
                let tier = self.parse_tier_opt()?;
                let body = self.parse_block()?;
                Ok(Expr::TierRpc {
                    tier,
                    body,
                    span: tok.span,
                })
            }
            TokenKind::Match => {
                let first = self.pos;
                let is_statement = first == self.statement;
                let value = self.parse_match()?;
                self.bool_match(&value, first);
                if is_statement {
                    self.expect_no_operator_after("match")?;
                }
                Ok(value)
            }
            TokenKind::If => {
                self.bump();
                let cond = self.parse_expr_no_struct_lit()?;
                let then_blk = self.parse_block()?;
                self.expect(&TokenKind::Else, "'else'")?;
                let else_blk = if self.check(&TokenKind::If) {
                    Block {
                        span: self.peek().span,
                        stmts: Vec::new(),
                        tail: Some(Box::new(self.nested(Self::parse_primary)?)),
                    }
                } else {
                    self.parse_block()?
                };
                Ok(Expr::IfExpr {
                    cond: Box::new(cond),
                    then_blk,
                    else_blk,
                    span: tok.span,
                })
            }
            TokenKind::Pipe => {
                self.bump();
                let mut params = Vec::new();
                let mut names = DistinctNames::new("closure parameter");
                if self.check(&TokenKind::Pipe) {
                    return Err(ParseError {
                        span: self.peek().span,
                        message: "write '||' without a space for a closure with no parameters"
                            .into(),
                    });
                }
                while !self.check(&TokenKind::Pipe) && !self.check(&TokenKind::Eof) {
                    let (pname, span) = self.expect_binding("closure parameter")?;
                    names.add(&pname, span)?;
                    params.push(pname);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                if self.check(&TokenKind::OrOr) {
                    return Err(ParseError {
                        span: self.peek().span,
                        message: "separate the parameter list from a nested closure with a space, as in '|x| |y| x'".into(),
                    });
                }
                self.expect(&TokenKind::Pipe, "'|'")?;
                let body = self.parse_expr()?;
                Ok(Expr::Closure {
                    params,
                    body: Box::new(body),
                    span: tok.span,
                })
            }
            TokenKind::OrOr => {
                self.bump();
                let body = self.parse_expr()?;
                Ok(Expr::Closure {
                    params: Vec::new(),
                    body: Box::new(body),
                    span: tok.span,
                })
            }
            TokenKind::LParen => self.with_struct_lit(true, |p| {
                p.bump();
                if p.eat(&TokenKind::RParen) {
                    return Ok(Expr::UnitLit(tok.span));
                }
                let inner = p.parse_expr()?;
                if p.eat(&TokenKind::DotDot) {
                    let hi = p.parse_expr()?;
                    p.expect(&TokenKind::RParen, "')'")?;
                    return Ok(Expr::MethodCall {
                        receiver: "Range".into(),
                        method: "new".into(),
                        args: vec![
                            CallArg {
                                mode: ParamMode::Read,
                                expr: inner,
                                span: tok.span,
                            },
                            CallArg {
                                mode: ParamMode::Read,
                                expr: hi,
                                span: tok.span,
                            },
                        ],
                        span: tok.span,
                    });
                }
                if p.eat(&TokenKind::Comma) {
                    let mut elems = vec![inner];
                    while !p.check(&TokenKind::RParen) && !p.check(&TokenKind::Eof) {
                        elems.push(p.parse_expr()?);
                        if !p.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    let rspan = p.expect(&TokenKind::RParen, "')'")?.span;
                    if elems.len() < 2 || elems.len() > 4 {
                        return Err(ParseError {
                            message: format!(
                                "tuple literals support between 2 and 4 elements, found {}",
                                elems.len()
                            ),
                            span: rspan,
                        });
                    }
                    let name = format!("Tuple{}", elems.len());
                    let fields = elems
                        .into_iter()
                        .enumerate()
                        .map(|(i, e)| (format!("_{}", i), e))
                        .collect();
                    return Ok(Expr::StructLit {
                        name,
                        fields,
                        span: tok.span,
                    });
                }
                p.expect(&TokenKind::RParen, "')'")?;
                Ok(inner)
            }),
            TokenKind::LBracket => self.with_struct_lit(true, |p| {
                p.bump();
                let mut elems = Vec::new();
                while !p.check(&TokenKind::RBracket) && !p.check(&TokenKind::Eof) {
                    let value = p.parse_expr()?;
                    if elems.is_empty() && p.eat(&TokenKind::Semi) {
                        let n = p.array_len()?;
                        return Ok(Expr::Call {
                            callee: "$repeat".into(),
                            args: vec![
                                CallArg::read(value),
                                CallArg::read(Expr::IntLit(n as i128, tok.span)),
                            ],
                            span: tok.span,
                        });
                    }
                    elems.push(value);
                    if !p.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                p.expect(&TokenKind::RBracket, "']'")?;
                Ok(Expr::VecLit {
                    elems,
                    ty: None,
                    span: tok.span,
                })
            }),
            TokenKind::Ident(mut name) => {
                self.bump();
                if (self.original_name)(&name) == "new"
                    && matches!(self.peek().kind, TokenKind::Ident(_))
                    && let Some((ty, variant, span)) = self.speculate(Self::constructor_head)
                {
                    if name != "new" {
                        self.marked_keywords.push(name);
                    }
                    let name = ty;
                    if variant.is_none() && (name == "Map" || name.starts_with("Map<")) {
                        return self.with_struct_lit(true, |p| p.parse_map_lit(name, span));
                    }
                    let head = self.consumed_end();
                    let (first, last) = (self.token_at(tok.span.start), self.pos - 1);
                    let fields = self.parse_struct_field_inits(tok.span.start, &name)?;
                    if fields.is_empty()
                        && let Some(variant) = &variant
                        && variant.starts_with(char::is_uppercase)
                        && is_type_name(&name)
                    {
                        let end = self.consumed_end();
                        let edits = [(tok.span.start..span.start, ""), (head..end, "")];
                        self.old(spellings::UNIT_VARIANT, edits);
                    } else if let (Some(variant), Some(first)) = (&variant, first) {
                        self.option_value(&name, variant, &fields, first, last);
                    }
                    return Ok(match variant {
                        Some(variant) => Expr::VariantLit {
                            typestate: name,
                            variant,
                            fields,
                            span,
                        },
                        None => Expr::StructLit { name, fields, span },
                    });
                }
                while self.eat(&TokenKind::ColonColon) {
                    let (sub, _) = self.expect_ident("qualified symbol name")?;
                    name = format!("{}::{}", name, sub);
                }
                let is_upper_head = is_type_name(&name);
                let mut receiver_span = tok.span;
                if is_upper_head {
                    let before_args = self.pos;
                    name = self.constructor_type(name);
                    // Explicit defaults such as Map<u64,u64> collapse to Map.
                    // Keep the complete written receiver for method-call edits.
                    if self.pos > before_args {
                        receiver_span.end = self.tokens[self.pos - 1].span.end;
                    }
                }
                if name == "comptime" && self.check(&TokenKind::LParen) {
                    self.bump();
                    let inner = self.parse_expr()?;
                    self.expect(&TokenKind::RParen, "')'")?;
                    return Ok(Expr::Comptime {
                        expr: Box::new(inner),
                        span: tok.span,
                    });
                }
                if name == "f"
                    && let TokenKind::Str(raw) = self.peek().kind.clone()
                {
                    let s_span = self.peek().span;
                    if s_span.line == tok.span.line && s_span.col == tok.span.col + 1 {
                        self.bump();
                        let parts = self.parse_format_string_parts(&raw, s_span)?;
                        return Ok(Expr::FormatStr {
                            parts,
                            span: tok.span,
                        });
                    }
                }
                // Function call
                if self.check(&TokenKind::LParen) {
                    let args = self.parse_call_args()?;
                    return Ok(Expr::Call {
                        callee: name,
                        args,
                        span: tok.span,
                    });
                }
                if is_upper_head {
                    self.reject_implicit_constructor(tok.span)?;
                }
                Ok(Expr::Var(name, receiver_span))
            }
            _ => Err(ParseError {
                message: format!("unexpected token {:?} in expression", tok.kind),
                span: tok.span,
            }),
        }
    }

    fn reject_implicit_constructor(&self, span: Span) -> Result<(), ParseError> {
        // A header may end in a variable or unit variant followed by its body.
        // A field label, however, cannot start a body.
        if self.check(&TokenKind::LBrace)
            && (!self.no_struct_lit
                || matches!(
                    (&self.peek_n(1).kind, &self.peek_n(2).kind),
                    (TokenKind::Ident(_), TokenKind::Colon | TokenKind::Comma)
                ))
        {
            return Err(ParseError {
                message: "value constructors require 'new' before the type, e.g. new Point { x }"
                    .into(),
                span,
            });
        }
        Ok(())
    }

    pub(super) fn parse_map_lit(
        &mut self,
        raw_name: String,
        span: Span,
    ) -> Result<Expr, ParseError> {
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut entries: Vec<(Expr, Expr)> = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let k = self.parse_expr()?;
            self.expect(&TokenKind::Colon, "':'")?;
            let v = self.parse_expr()?;
            entries.push((k, v));
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "'}'")?;

        let map_ty = if raw_name.starts_with("Map<") {
            raw_name
        } else if let Some((k0, v0)) = entries.first() {
            let kt = match k0 {
                Expr::StrLit(_, _) | Expr::FormatStr { .. } => "str",
                Expr::BoolLit(_, _) => "bool",
                Expr::Unary {
                    op: UnaryOp::Neg, ..
                } => "i64",
                _ => "u64",
            };
            let vt = match v0 {
                Expr::Unary {
                    op: UnaryOp::Neg,
                    expr,
                    ..
                } if matches!(**expr, Expr::FloatLit(..)) => "f64",
                Expr::FloatLit(_, _) => "f64",
                Expr::StrLit(_, _) | Expr::FormatStr { .. } => "str",
                Expr::BoolLit(_, _) => "bool",
                Expr::Unary {
                    op: UnaryOp::Neg, ..
                } => "i64",
                _ => "u64",
            };
            if kt == "u64" && vt == "u64" {
                "Map".to_string()
            } else {
                format!("Map<{kt},{vt}>")
            }
        } else {
            "Map".to_string()
        };

        if entries.is_empty() {
            return Ok(Expr::MethodCall {
                receiver: map_ty,
                method: "new".into(),
                args: Vec::new(),
                span,
            });
        }

        let tmp = format!("__map_lit_{}", self.made_up());
        let mut stmts = Vec::with_capacity(1 + entries.len());
        stmts.push(Stmt::Let {
            mutable: true,
            name: tmp.clone(),
            ty: Some(TypeExpr::Named(match map_ty.as_str() {
                "Map<u64,u64>" => "Map".into(),
                _ => map_ty.clone(),
            })),
            value: Expr::MethodCall {
                receiver: map_ty.clone(),
                method: "with_capacity".into(),
                args: vec![CallArg {
                    mode: ParamMode::Read,
                    expr: Expr::IntLit(entries.len() as i128, span),
                    span,
                }],
                span,
            },
            span,
        });
        for (k, v) in entries {
            let esp = k.span();
            stmts.push(Stmt::ExprStmt {
                expr: Expr::MethodCall {
                    receiver: tmp.clone(),
                    method: "set".into(),
                    args: vec![
                        CallArg {
                            mode: ParamMode::Read,
                            expr: k,
                            span: esp,
                        },
                        CallArg {
                            mode: ParamMode::Read,
                            expr: v,
                            span: esp,
                        },
                    ],
                    span: esp,
                },
                span: esp,
            });
        }
        Ok(Expr::IfExpr {
            cond: Box::new(Expr::BoolLit(true, span)),
            then_blk: Block {
                stmts,
                tail: Some(Box::new(Expr::Var(tmp, span))),
                span,
            },
            else_blk: Block {
                stmts: Vec::new(),
                tail: Some(Box::new(Expr::MethodCall {
                    receiver: map_ty,
                    method: "new".into(),
                    args: Vec::new(),
                    span,
                })),
                span,
            },
            span,
        })
    }

    pub(super) fn parse_handle(&mut self) -> Result<Expr, ParseError> {
        let span = self.expect(&TokenKind::Handle, "'handle'")?.span;
        let body = self.parse_expr()?;
        self.expect(&TokenKind::With, "'with'")?;
        let effect = self.parse_path("effect name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut arms = Vec::new();
        let mut ops = DistinctNames::new("handler of the operation");
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let aspan = self.peek().span;
            let (op_name, _) = self.expect_ident("effect op name")?;
            ops.add(&op_name, aspan)?;
            let mut params = Vec::new();
            let mut names = DistinctNames::new("handler parameter");
            self.expect(&TokenKind::LParen, "'(' for the handler parameter list, even for an operation with no arguments (use '()')")?;
            while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                let (p, span) = self.expect_binding("handler param")?;
                names.add(&p, span)?;
                params.push(p);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen, "')'")?;
            self.expect(&TokenKind::FatArrow, "'=>'")?;
            let arm_body = self.parse_expr()?;
            arms.push(HandlerArm {
                op_name,
                params,
                body: arm_body,
                span: aspan,
            });
            self.comma_between("handler arms")?;
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(Expr::Handle {
            body: Box::new(body),
            effect,
            arms,
            span,
        })
    }

    pub(super) fn parse_match(&mut self) -> Result<Expr, ParseError> {
        let span = self.expect(&TokenKind::Match, "'match'")?.span;
        let scrutinee = self.parse_expr_no_struct_lit()?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut arms = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let aspan = self.peek().span;
            let open = self.whole_variants.len();
            let pattern = self.parse_pattern()?;
            let guard = if self.eat(&TokenKind::If) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect(&TokenKind::FatArrow, "'=>'")?;
            let is_block = self.check(&TokenKind::LBrace);
            let body = if is_block {
                self.parse_block()?.into_value()
            } else {
                self.parse_expr()?
            };
            self.arm_spellings(open);
            arms.push(MatchArm {
                pattern,
                guard,
                body,
                span: aspan,
            });
            if !is_block || self.check(&TokenKind::Comma) {
                self.comma_between("match arms")?;
            }
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(Expr::Match {
            scrutinee: Box::new(scrutinee),
            arms,
            span,
        })
    }

    pub(super) fn parse_pattern(&mut self) -> Result<Pattern, ParseError> {
        let first = self.parse_single_pattern()?;
        if self.check(&TokenKind::Pipe) {
            let mut alts = vec![first];
            let mut bound = pattern_binds(&alts[0]);
            bound.sort_unstable();
            let bound: Vec<String> = bound.into_iter().map(String::from).collect();
            while self.eat(&TokenKind::Pipe) {
                let span = self.peek().span;
                let alt = self.parse_single_pattern()?;
                let mut names = pattern_binds(&alt);
                names.sort_unstable();
                if names != bound {
                    let list = |names: &[&str]| match names {
                        [] => "nothing".to_string(),
                        names => format!("'{}'", names.join("', '")),
                    };
                    let first: Vec<&str> = bound.iter().map(String::as_str).collect();
                    return Err(ParseError {
                        message: format!(
                            "this alternative binds {}, and the first one binds {}: all have to bind the same names",
                            list(&names),
                            list(&first)
                        ),
                        span,
                    });
                }
                alts.push(alt);
            }
            Ok(Pattern::Or(alts))
        } else {
            Ok(first)
        }
    }

    fn parse_signed_int_pat(&mut self) -> Result<i128, ParseError> {
        let neg = self.eat(&TokenKind::Minus);
        let tok = self.peek().clone();
        if let TokenKind::Int(v) = tok.kind {
            self.bump();
            Ok(if neg { -v } else { v })
        } else {
            Err(ParseError {
                message: format!("expected integer literal in pattern, found {:?}", tok.kind),
                span: tok.span,
            })
        }
    }

    fn parse_single_pattern(&mut self) -> Result<Pattern, ParseError> {
        let first = self.pos;
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Let => {
                self.bump();
                let (name, _) = self.expect_binding("pattern binding after 'let'")?;
                Ok(Pattern::Bind(name))
            }
            TokenKind::Underscore => {
                self.bump();
                Ok(Pattern::Wildcard)
            }
            TokenKind::Int(_) | TokenKind::Minus => {
                let start = self.parse_signed_int_pat()?;
                if self.eat(&TokenKind::DotDotEq) {
                    let end = self.parse_signed_int_pat()?;
                    Ok(Pattern::Range {
                        start,
                        end,
                        inclusive: true,
                    })
                } else if self.eat(&TokenKind::DotDot) {
                    let end = self.parse_signed_int_pat()?;
                    Ok(Pattern::Range {
                        start,
                        end,
                        inclusive: false,
                    })
                } else {
                    Ok(Pattern::Int(start))
                }
            }
            TokenKind::True => {
                self.bump();
                Ok(Pattern::Bool(true))
            }
            TokenKind::False => {
                self.bump();
                Ok(Pattern::Bool(false))
            }
            TokenKind::Str(s) => {
                self.bump();
                Ok(Pattern::Str(s))
            }
            TokenKind::LParen => {
                self.bump();
                let mut pats = Vec::new();
                let mut names = DistinctNames::new("pattern binding");
                while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                    let span = self.peek().span;
                    let pat = self.nested(Self::parse_pattern)?;
                    for name in pattern_binds(&pat) {
                        names.add(name, span)?;
                    }
                    pats.push(pat);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                let rspan = self.expect(&TokenKind::RParen, "')'")?.span;
                if pats.len() < 2 || pats.len() > 4 {
                    return Err(ParseError {
                        message: format!(
                            "tuple patterns support between 2 and 4 elements, found {}",
                            pats.len()
                        ),
                        span: rspan,
                    });
                }
                Ok(Pattern::Tuple(pats))
            }
            TokenKind::Ident(mut ts) => {
                self.bump();
                while self.eat(&TokenKind::ColonColon) {
                    let (sub, _) = self.expect_ident("qualified enum/typestate name")?;
                    ts = format!("{}::{}", ts, sub);
                }
                // `Some(v)`, `Ok(v)` and `Err(e)` bind the value in the variant.
                let original = (self.original_name)(&ts);
                let constructor = shorthand::enum_of(original);
                if let Some(kind) =
                    constructor.filter(|_| original != "None" && self.eat(&TokenKind::LParen))
                {
                    let bind = if self.eat(&TokenKind::Underscore) {
                        None
                    } else {
                        Some(self.expect_binding("name or `_`")?.0)
                    };
                    self.expect(&TokenKind::RParen, "')'")?;
                    return Ok(shorthand::pattern(kind, ts, bind));
                }
                if ts.contains("::") && !matches!(self.peek().kind, TokenKind::Dot | TokenKind::Lt)
                {
                    let (path, last) = ts.rsplit_once("::").unwrap_or_default();
                    return Err(ParseError {
                        message: format!(
                            "'{ts}' is not a pattern: write `{path}.{last}` for a variant"
                        ),
                        span: tok.span,
                    });
                }
                if self.check(&TokenKind::If)
                    || self.check(&TokenKind::FatArrow)
                    || self.check(&TokenKind::Comma)
                    || self.check(&TokenKind::RParen)
                    || self.check(&TokenKind::Pipe)
                {
                    if let Some(kind) = constructor {
                        if original != "None" {
                            let end = tok.span.end;
                            self.old(spellings::PAYLOAD_PATTERN, [(end..end, "(_)")]);
                        }
                        return Ok(shorthand::pattern(kind, ts, None));
                    }
                    return Err(ParseError {
                        message: format!(
                            "bare pattern '{ts}' cannot bind a value: qualify a variant as 'Type.{ts}', write 'let {ts}' for a new binding, or use '_' to match anything"
                        ),
                        span: tok.span,
                    });
                }
                if self.eat(&TokenKind::Lt) {
                    let mut targs = Vec::new();
                    loop {
                        targs.push(self.parse_type()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect_gt()?;
                    if !self.check(&TokenKind::Dot) {
                        return Err(ParseError {
                            message: format!(
                                "expected '.Variant' after type arguments in pattern; use '{ts}.Variant' to select a variant"
                            ),
                            span: self.peek().span,
                        });
                    }
                    let joined = targs
                        .iter()
                        .map(TypeExpr::display)
                        .collect::<Vec<_>>()
                        .join(",");
                    ts = format!("{ts}<{joined}>");
                }
                self.expect(&TokenKind::Dot, "'.' before the variant name")?;
                let variant_at = self.pos;
                let (variant, _) = self.expect_ident("enum variant")?;
                let (bind, payload) = if self.eat_contextual("as") {
                    (Some(self.expect_binding("whole variant binding")?.0), false)
                } else if self.check(&TokenKind::LParen) {
                    let span = self.bump().span;
                    let bind = if self.eat(&TokenKind::Underscore) {
                        None
                    } else {
                        Some(self.expect_binding("pattern binding")?.0)
                    };
                    self.expect(&TokenKind::RParen, "')'")?;
                    let owner = (self.original_name)(
                        ts.split_once('<').map_or(ts.as_str(), |(name, _)| name),
                    );
                    let tag = (self.original_name)(&variant);
                    if tag == "None" || shorthand::enum_of(tag) != Some(owner) {
                        let hint = match &bind {
                            Some(name) => format!("use `as {name}` to bind the whole variant"),
                            None => "omit `(_)` to match only the tag".into(),
                        };
                        return Err(ParseError {
                            message: format!(
                                "{hint}. Parentheses only extract the payload of Option.Some, Result.Ok or Result.Err"
                            ),
                            span,
                        });
                    }
                    let payload = bind.is_some();
                    (bind, payload)
                } else {
                    (None, false)
                };
                let pattern = Pattern::Variant {
                    typestate: ts,
                    variant,
                    bind,
                    payload,
                };
                self.option_pattern(&pattern, first, variant_at);
                Ok(pattern)
            }
            _ => Err(ParseError {
                message: format!("expected match pattern, found {:?}", tok.kind),
                span: tok.span,
            }),
        }
    }

    fn parse_format_string_parts(
        &mut self,
        raw: &str,
        span: Span,
    ) -> Result<Vec<FormatPart>, ParseError> {
        let mut parts = Vec::new();
        let mut cur = String::new();
        let chars: Vec<char> = raw.chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            if chars[i] == '{' {
                if i + 1 < chars.len() && chars[i + 1] == '{' {
                    cur.push('{');
                    i += 2;
                    continue;
                }
                if !cur.is_empty() {
                    parts.push(FormatPart::Lit(std::mem::take(&mut cur)));
                }
                i += 1;
                let first = i;
                let positions = &self.format_positions[&span.start];
                let mut escaped_end = None;
                i = crate::lexer::scan_interpolation(&chars, first, |at| {
                    // Decoding the outer string must not turn commented text into code.
                    let newline = positions[at];
                    if newline.end - newline.start > 1 {
                        escaped_end.get_or_insert(newline);
                    }
                });
                if let Some(span) = escaped_end {
                    return Err(ParseError {
                        message: "end an interpolation line comment with a physical newline or use /* ... */".into(),
                        span,
                    });
                }
                let expr_src: String = chars[first..i].iter().collect();
                // Inner tokens use UTF-8 byte offsets, while escapes and Unicode
                // each occupy one decoded character. EOF points at the closing brace.
                let offsets: Vec<_> = expr_src.char_indices().map(|(n, _)| n).collect();
                let at = |byte| positions[first + offsets.partition_point(|&n| n < byte)];
                let mut inner = Parser::new_at(&expr_src, |local| {
                    let start = at(local.start);
                    Span {
                        // A zero-width EOF still has a visible delimiter in the source.
                        end: at(local.end).start.max(start.end),
                        ..start
                    }
                })?;
                if i == chars.len() {
                    return Err(ParseError {
                        message: "unterminated '{...}' inside format string".into(),
                        span: positions[first - 1],
                    });
                }
                i += 1;
                inner.original_name = self.original_name.clone();
                inner.source = self.source.clone();
                inner.file = self.file;
                inner.in_format = true;
                inner.depth = self.depth;
                inner.next_made_up = self.next_made_up;
                let e = inner.parse_expr()?;
                inner.expect_end()?;
                self.marked_keywords.extend(inner.marked_keywords);
                self.spellings.extend(inner.spellings);
                self.next_made_up = inner.next_made_up;
                self.height = self.height.max(inner.height);
                parts.push(FormatPart::Expr(e));
            } else if chars[i] == '}' {
                if chars.get(i + 1) != Some(&'}') {
                    return Err(ParseError {
                        message: "unmatched '}' in format string: use '}}' for a literal '}'"
                            .into(),
                        span: self.format_positions[&span.start][i],
                    });
                }
                cur.push('}');
                i += 2;
            } else {
                cur.push(chars[i]);
                i += 1;
            }
        }
        if !cur.is_empty() || parts.is_empty() {
            parts.push(FormatPart::Lit(cur));
        }
        Ok(parts)
    }
}

/// The names that a pattern binds. Each alternative of an or-pattern binds the same ones.
pub(crate) fn pattern_binds(pat: &Pattern) -> Vec<&str> {
    match pat {
        Pattern::Bind(name) => vec![name],
        Pattern::Variant { bind, .. } => bind.iter().map(String::as_str).collect(),
        Pattern::Tuple(pats) => pats.iter().flat_map(pattern_binds).collect(),
        Pattern::Or(alts) => alts.first().map(pattern_binds).unwrap_or_default(),
        Pattern::Wildcard
        | Pattern::Int(_)
        | Pattern::Range { .. }
        | Pattern::Bool(_)
        | Pattern::Str(_) => Vec::new(),
    }
}

/// Gives the call `e` of a method `get` or `pop` the name in `OPTION_READS`.
fn mark_option_read(e: &mut Expr) {
    let (Expr::MethodCall { method, args, .. } | Expr::MethodCallExpr { method, args, .. }) = e
    else {
        return;
    };
    let args = args.len();
    let found = OPTION_READS
        .iter()
        .find(|read| method == read.plain && args == read.args);
    if let Some(read) = found {
        *method = read.marked.into();
    }
}
