//! Block and statement parsing (`let`, assignments, `return`, `fail`, `if`, `while`, `for`, `par_for`, `parallel`, `spawn`, `arena`).

use super::{DistinctNames, ParseError, Parser, spellings};
use crate::ast::*;
use crate::lexer::TokenKind;

impl Parser {
    pub(super) fn parse_block(&mut self) -> Result<Block, ParseError> {
        self.nested(|p| p.with_struct_lit(true, Self::parse_block_inner))
    }

    fn parse_block_inner(&mut self) -> Result<Block, ParseError> {
        let span = self.expect(&TokenKind::LBrace, "'{'")?.span;
        let mut stmts = Vec::new();
        let mut tail = None;

        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            match self.peek().kind {
                TokenKind::Let => stmts.extend(self.parse_let_stmts()?),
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
                TokenKind::Ident(ref kw)
                    if kw == "par_for"
                        && self
                            .tokens
                            .get(self.pos + 1)
                            .is_some_and(|t| matches!(t.kind, TokenKind::Ident(_))) =>
                {
                    stmts.push(self.parse_par_for()?);
                }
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
                    let (stmt, branch_tail) = self.parse_if_stmt()?;
                    if self.check(&TokenKind::RBrace) {
                        tail = end_with_if(&mut stmts, stmt);
                        break;
                    }
                    let has_else = matches!(
                        stmt,
                        Stmt::If {
                            else_blk: Some(_),
                            ..
                        }
                    );
                    let end = self.consumed_end();
                    let semi = self.eat(&TokenKind::Semi);
                    let separates = (has_else && branch_tail || self.check(&TokenKind::Question))
                        && self.expect_no_operator_after("if").is_err();
                    if !semi && separates {
                        self.expect_no_operator_after("if")?;
                    }
                    // Without the `;` an `if` at the end can be the value of the block.
                    if semi && !separates && !(self.check(&TokenKind::RBrace) && has_value(&stmt)) {
                        let semi = self.consumed_end();
                        self.old(spellings::IF_SEMICOLON, [(end..semi, "")]);
                    }
                    stmts.push(stmt);
                }
                _ => {
                    let first = self.pos;
                    self.statement = first;
                    let expr = self.parse_expr()?;
                    if matches!(
                        self.peek().kind,
                        TokenKind::Eq | TokenKind::PlusEq | TokenKind::MinusEq | TokenKind::OpEq(_)
                    ) {
                        let op_tok = self.bump();
                        if op_tok.kind == TokenKind::Eq
                            && self.check(&TokenKind::Minus)
                            && op_tok.span.end == self.peek().span.start
                        {
                            return Err(ParseError {
                                message: "ambiguous `=-`: write `x = -value` to assign or `x -= value` to subtract".into(),
                                span: op_tok.span,
                            });
                        }
                        let value = if op_tok.kind == TokenKind::Eq {
                            self.parse_stored()?
                        } else {
                            self.parse_expr()?
                        };
                        self.expect(&TokenKind::Semi, "';'")?;
                        self.assignment(&expr, &value, first, &op_tok);
                        if op_tok.kind != TokenKind::Eq {
                            check_compound_target(&expr, &op_tok.kind, &value)?;
                        }
                        let (op, final_val) = match op_tok.kind {
                            TokenKind::Eq => (AssignOp::Assign, value),
                            TokenKind::PlusEq => (AssignOp::AddAssign, value),
                            TokenKind::MinusEq => (AssignOp::SubAssign, value),
                            TokenKind::OpEq(op) => (
                                AssignOp::Assign,
                                Expr::Binary {
                                    op,
                                    lhs: Box::new(expr.clone()),
                                    rhs: Box::new(value),
                                    span: op_tok.span,
                                },
                            ),
                            _ => unreachable!(),
                        };
                        if is_nested_element(&expr) {
                            stmts.push(set_element(expr, op, final_val, op_tok.span)?);
                            continue;
                        }
                        let target = self.expr_to_lvalue(expr)?;
                        stmts.push(Stmt::Assign {
                            target,
                            op,
                            value: final_val,
                            span: op_tok.span,
                        });
                    } else if self.eat(&TokenKind::Semi) {
                        self.set_statement(&expr, first);
                        let es = expr.span();
                        stmts.push(Stmt::ExprStmt { expr, span: es });
                    } else if self.check(&TokenKind::RBrace) {
                        tail = Some(Box::new(expr));
                        break;
                    } else if matches!(expr, Expr::Match { .. })
                        && self.tokens[self.pos - 1].kind == TokenKind::RBrace
                    {
                        // Like an `if`, a `match` ends its statement with its last brace.
                        let span = expr.span();
                        stmts.push(Stmt::ExprStmt { expr, span });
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

    /// Refuses what can go on with the value of the `if` or `match` that starts a statement, or can
    /// start a new expression.
    pub(super) fn expect_no_operator_after(&self, what: &str) -> Result<(), ParseError> {
        let next = self.peek();
        if !matches!(
            next.kind,
            TokenKind::Minus
                | TokenKind::Question
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::Pipe
                | TokenKind::OrOr
        ) {
            return Ok(());
        }
        Err(ParseError {
            message: format!(
                "this could go on with the value of the `{what}` before it, or start a new expression: put the `{what}` in parentheses, or a `;` after it"
            ),
            span: next.span,
        })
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
            Expr::MethodCallExpr {
                receiver,
                method,
                mut args,
                span,
            } if method == "$index" => {
                if let Expr::FieldAccess { expr, field, .. } = *receiver
                    && let Expr::Var(table, _) = *expr
                {
                    return Ok(LValue::TableField {
                        table,
                        field: format!("$index{field}"),
                        key: Box::new(args.remove(0).expr),
                        span,
                    });
                }
                Err(ParseError {
                    message: "invalid array assignment target".into(),
                    span,
                })
            }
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

    /// The value of a `let` or an assignment. `take v` ends the variable `v`, as in an argument.
    fn parse_stored(&mut self) -> Result<Expr, ParseError> {
        let span = self.peek().span;
        if !self.eat(&TokenKind::Take) {
            return self.parse_expr();
        }
        let value = self.parse_expr()?;
        if !matches!(
            value,
            Expr::Var(..) | Expr::FieldAccess { .. } | Expr::TableIndex { .. }
        ) {
            return Err(ParseError {
                message: "`take` moves the value of a variable. A new value needs no `take`".into(),
                span,
            });
        }
        Ok(value.into_taken(span))
    }

    pub(super) fn parse_let_stmts(&mut self) -> Result<Vec<Stmt>, ParseError> {
        let span = self.expect(&TokenKind::Let, "'let'")?.span;
        // Tuple destructuring: `let (a, mut b, _) [: (T0, T1, T2)] = expr;`
        if self.eat(&TokenKind::LParen) {
            let mut bindings: Vec<(bool, Option<String>, Span)> = Vec::new();
            let mut names = DistinctNames::new("tuple binding");
            while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                let bspan = self.peek().span;
                if self.eat(&TokenKind::Underscore) {
                    bindings.push((false, None, bspan));
                } else {
                    let is_mut = self.eat(&TokenKind::Mut);
                    let (bname, nspan) = self.expect_binding("tuple binding name")?;
                    names.add(&bname, nspan)?;
                    bindings.push((is_mut, Some(bname), nspan));
                }
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            let rspan = self.expect(&TokenKind::RParen, "')'")?.span;
            if bindings.len() < 2 || bindings.len() > 4 {
                return Err(ParseError {
                    message: format!(
                        "tuple destructuring supports between 2 and 4 elements, found {}",
                        bindings.len()
                    ),
                    span: rspan,
                });
            }
            let ty = if self.eat(&TokenKind::Colon) {
                Some(self.parse_type()?)
            } else {
                None
            };
            self.expect(&TokenKind::Eq, "'='")?;
            let value = self.parse_stored()?;
            self.expect(&TokenKind::Semi, "';'")?;

            // Direct destructuring of a tuple literal without explicit type annotation
            // evaluates elements into temps first so `let (a, b) = (b, a);` and moving
            // owned containers (`Vec`/`Map`) both work cleanly without DROP_ALIAS.
            if ty.is_none()
                && let Expr::StructLit {
                    ref name,
                    ref fields,
                    ..
                } = value
                && name == &format!("Tuple{}", bindings.len())
                && fields.len() == bindings.len()
                && (0..bindings.len())
                    .all(|i| fields.iter().any(|(key, _)| tuple_index(key) == Some(i)))
            {
                let mut out = Vec::with_capacity(bindings.len() * 2);
                // Evaluate in source order, then move each temporary by field index.
                let mut tmps = vec![String::new(); bindings.len()];
                let id = self.made_up();
                for (key, fexpr) in fields {
                    let idx = tuple_index(key).expect("complete tuple fields");
                    let tname = format!("__tup_{id}_{idx}");
                    out.push(Stmt::Let {
                        mutable: false,
                        name: tname.clone(),
                        ty: None,
                        value: fexpr.clone(),
                        span,
                    });
                    tmps[idx] = tname;
                }
                for (idx, (is_mut, bname, bspan)) in bindings.into_iter().enumerate() {
                    if let Some(var) = bname {
                        out.push(Stmt::Let {
                            mutable: is_mut,
                            name: var,
                            ty: None,
                            value: Expr::Var(tmps[idx].clone(), bspan),
                            span: bspan,
                        });
                    }
                }
                return Ok(out);
            }

            // Each named projection is a declared binding when the pattern is typed.
            // Otherwise mutable inference would discard the element's refinement.
            let element_types = match &ty {
                Some(TypeExpr::Named(name)) => {
                    crate::opt::generic_types::parse_generic_inst_str(name)
                        .filter(|(base, args)| {
                            base == &format!("Tuple{}", bindings.len())
                                && args.len() == bindings.len()
                        })
                        .map(|(_, args)| args)
                }
                _ => None,
            };
            let prefix = TUPLE_BINDINGS[bindings.len() - 2].1;
            let tmp = format!("{prefix}{}", self.made_up());
            let mut out = Vec::with_capacity(1 + bindings.len());
            out.push(Stmt::Let {
                mutable: false,
                name: tmp.clone(),
                ty,
                value,
                span,
            });
            for (idx, (is_mut, bname, bspan)) in bindings.into_iter().enumerate() {
                if let Some(var) = bname {
                    out.push(Stmt::Let {
                        mutable: is_mut,
                        name: var,
                        ty: element_types.as_ref().map(|types| types[idx].clone()),
                        value: Expr::FieldAccess {
                            expr: Box::new(Expr::Var(tmp.clone(), bspan)),
                            field: format!("_{}", idx),
                            span: bspan,
                        },
                        span: bspan,
                    });
                }
            }
            return Ok(out);
        }

        if self.eat(&TokenKind::Underscore) {
            self.expect(&TokenKind::Eq, "'='")?;
            let expr = self.parse_expr()?;
            self.expect(&TokenKind::Semi, "';' after let binding")?;
            return Ok(vec![Stmt::ExprStmt { expr, span }]);
        }
        let mutable = self.eat(&TokenKind::Mut);
        let (name, name_span) = self.expect_binding("variable name")?;
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "'='")?;
        let start = self.pos;
        let value = self.parse_stored()?;
        if ty.is_none() {
            self.let_spelling(name_span.end, start);
        }
        // parse_primary canonicalizes Vec<u64> to Vec. Keep an explicit constructor's
        // element type on the binding so a later push cannot infer a different one.
        let ty = ty.or_else(|| {
            let Expr::MethodCall {
                receiver, method, ..
            } = &value
            else {
                return None;
            };
            if !matches!(method.as_str(), "new" | "zeroed" | "with_capacity")
                || !matches!(receiver.as_str(), "Vec" | "Map")
            {
                return None;
            }
            let mut tokens = self.tokens[start..self.pos]
                .iter()
                .skip_while(|t| t.kind == TokenKind::LParen);
            (matches!(tokens.next().map(|t| &t.kind), Some(TokenKind::Ident(n)) if n == receiver)
                && tokens.next().is_some_and(|t| t.kind == TokenKind::Lt))
            .then(|| TypeExpr::Named(receiver.clone()))
        });
        self.expect(&TokenKind::Semi, "';'")?;
        Ok(vec![Stmt::Let {
            mutable,
            name,
            ty,
            value,
            span,
        }])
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

    /// Track any branch tail before lowering an `else if` to a block, which can
    /// hide a tail when another branch falls through without a value.
    fn parse_if_stmt(&mut self) -> Result<(Stmt, bool), ParseError> {
        let span = self.expect(&TokenKind::If, "'if'")?.span;
        let cond = self.parse_expr_no_struct_lit()?;
        let then_blk = self.parse_block()?;
        let mut branch_tail = then_blk.tail.is_some();
        let else_blk = if self.eat(&TokenKind::Else) {
            if self.check(&TokenKind::If) {
                let mut stmts = Vec::new();
                let (nested, nested_tail) = self.nested(Self::parse_if_stmt)?;
                branch_tail |= nested_tail;
                let tail = end_with_if(&mut stmts, nested);
                Some(Block { stmts, tail, span })
            } else {
                let block = self.parse_block()?;
                branch_tail |= block.tail.is_some();
                Some(block)
            }
        } else {
            None
        };
        Ok((
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                span,
            },
            branch_tail,
        ))
    }

    pub(super) fn parse_while(&mut self) -> Result<Stmt, ParseError> {
        let span = self.expect(&TokenKind::While, "'while'")?.span;
        let cond = self.parse_expr_no_struct_lit()?;
        let mut invariants = Vec::new();
        let mut decreases = None;
        loop {
            if self.eat(&TokenKind::Invariant) {
                invariants.extend(self.parse_clause_list()?);
            } else if !self.parse_decreases_opt(&mut decreases)? {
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
        // Map entry iteration: `for (k, v) in map { ... }`
        if self.eat(&TokenKind::LParen) {
            let k_span = self.peek().span;
            let k_bind = if self.eat(&TokenKind::Underscore) {
                None
            } else {
                let (k, ks) = self.expect_binding("map key variable")?;
                Some((k, ks))
            };
            self.expect(&TokenKind::Comma, "','")?;
            let v_bind = if self.eat(&TokenKind::Underscore) {
                None
            } else {
                let (v, vs) = self.expect_binding("map value variable")?;
                Some((v, vs))
            };
            let mut names = DistinctNames::new("loop variable");
            for (name, span) in k_bind.iter().chain(&v_bind) {
                names.add(name, *span)?;
            }
            let _ = self.eat(&TokenKind::Comma);
            self.expect(&TokenKind::RParen, "')'")?;
            self.expect(&TokenKind::In, "'in'")?;
            let iter_expr = self.parse_expr_no_struct_lit()?;
            let mut body = self.parse_block()?;

            // Indexed iteration sugar: `for (i, x) in v.enumerate() { ... }` is
            // `for x in v` with a counter.
            let items = match &iter_expr {
                Expr::MethodCall {
                    receiver,
                    method,
                    args,
                    span,
                } if method == "enumerate" && args.is_empty() => {
                    Some(Expr::Var(receiver.clone(), *span))
                }
                Expr::MethodCallExpr {
                    receiver,
                    method,
                    args,
                    ..
                } if method == "enumerate" && args.is_empty() => Some((**receiver).clone()),
                _ => None,
            };
            if let Some(iter) = items {
                let id = self.made_up();
                let count = format!("__ei_{id}");
                let mut scope_stmts = Vec::new();
                if let Some((index, sp)) = k_bind {
                    scope_stmts.push(Stmt::Let {
                        mutable: true,
                        name: count.clone(),
                        ty: Some(TypeExpr::U64),
                        value: Expr::IntLit(0, span),
                        span,
                    });
                    // The step comes first, so that a `continue` in the body cannot skip it.
                    let step = [
                        Stmt::Let {
                            mutable: false,
                            name: index,
                            ty: None,
                            value: Expr::Var(count.clone(), sp),
                            span: sp,
                        },
                        Stmt::Assign {
                            target: LValue::Var(count, sp),
                            op: AssignOp::AddAssign,
                            value: Expr::IntLit(1, sp),
                            span: sp,
                        },
                    ];
                    body.stmts.splice(0..0, step);
                }
                scope_stmts.push(Stmt::ForIn {
                    var: v_bind.map_or_else(|| format!("__ev_{id}"), |(v, _)| v),
                    iter,
                    body,
                    span,
                });
                return Ok(Stmt::If {
                    cond: Expr::BoolLit(true, span),
                    then_blk: Block {
                        stmts: scope_stmts,
                        tail: None,
                        span,
                    },
                    else_blk: None,
                    span,
                });
            }

            let id = self.made_up();
            let mut scope_stmts = Vec::new();
            let map_var = if let Expr::Var(ref vname, _) = iter_expr {
                vname.clone()
            } else {
                let mv = format!("__map_{id}");
                scope_stmts.push(Stmt::Let {
                    mutable: false,
                    name: mv.clone(),
                    ty: None,
                    value: iter_expr,
                    span,
                });
                mv
            };

            let need_keys = k_bind.is_some() || v_bind.is_none();
            let need_vals = v_bind.is_some();
            let mk = format!("__mk_{id}");
            let mv = format!("__mv_{id}");
            let mi = format!("__mi_{id}");

            if need_keys {
                scope_stmts.push(Stmt::Let {
                    mutable: false,
                    name: mk.clone(),
                    ty: None,
                    value: Expr::MethodCall {
                        receiver: map_var.clone(),
                        method: "keys".into(),
                        args: Vec::new(),
                        span,
                    },
                    span,
                });
            }
            if need_vals {
                scope_stmts.push(Stmt::Let {
                    mutable: false,
                    name: mv.clone(),
                    ty: None,
                    value: Expr::MethodCall {
                        receiver: map_var,
                        method: "values".into(),
                        args: Vec::new(),
                        span,
                    },
                    span,
                });
            }

            let len_recv = if need_keys { mk.clone() } else { mv.clone() };
            let mut prefix_stmts = Vec::new();
            if let Some((kname, ksp)) = k_bind {
                prefix_stmts.push(Stmt::Let {
                    mutable: false,
                    name: kname,
                    ty: None,
                    value: Expr::TableIndex {
                        table: mk,
                        key: Box::new(Expr::Var(mi.clone(), ksp)),
                        span: ksp,
                    },
                    span: ksp,
                });
            }
            if let Some((vname, vsp)) = v_bind {
                prefix_stmts.push(Stmt::Let {
                    mutable: false,
                    name: vname,
                    ty: None,
                    value: Expr::TableIndex {
                        table: mv,
                        key: Box::new(Expr::Var(mi.clone(), vsp)),
                        span: vsp,
                    },
                    span: vsp,
                });
            }
            let _ = k_span;
            prefix_stmts.extend(body.stmts);
            body.stmts = prefix_stmts;

            scope_stmts.push(Stmt::ForRange {
                var: mi,
                start: Expr::IntLit(0, span),
                end: Expr::MethodCall {
                    receiver: len_recv,
                    method: "len".into(),
                    args: Vec::new(),
                    span,
                },
                body,
                span,
            });

            // Wrap in a tight lexical `if true { ... }` scope so `__mk` and `__mv` are
            // deterministically dropped immediately when the `for (k, v)` loop exits!
            return Ok(Stmt::If {
                cond: Expr::BoolLit(true, span),
                then_blk: Block {
                    stmts: scope_stmts,
                    tail: None,
                    span,
                },
                else_blk: None,
                span,
            });
        }
        // No expression can read `_`.
        let var = if self.eat(&TokenKind::Underscore) {
            "_".into()
        } else {
            self.expect_binding("loop variable")?.0
        };
        self.expect(&TokenKind::In, "'in'")?;
        let first = self.pos;
        let start = self.parse_expr_no_struct_lit()?;
        self.range_parens(&start, first);
        if self.eat(&TokenKind::DotDot) {
            let end = self.parse_expr_no_struct_lit()?;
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
        let (var, _) = self.expect_binding("parallel loop variable")?;
        self.expect(&TokenKind::In, "'in'")?;
        let start = self.parse_expr_no_struct_lit()?;
        self.expect(&TokenKind::DotDot, "'..'")?;
        let end = self.parse_expr_no_struct_lit()?;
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
            let (acc, _) = self.expect_binding("reduction accumulator variable")?;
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

/// Whether an `if` can be a value: a branch gives a value and every other branch gives one, too, or
/// leaves the function.
fn has_value(stmt: &Stmt) -> bool {
    matches!(stmt, Stmt::If { then_blk, else_blk: Some(else_blk), .. }
        if (then_blk.tail.is_some() || else_blk.tail.is_some())
            && [then_blk, else_blk]
                .iter()
                .all(|b| b.tail.is_some() || block_always_terminates(b)))
}

/// Ends a block with an `if`, which is the value of the block if it can be one. Otherwise it is
/// one more statement.
fn end_with_if(stmts: &mut Vec<Stmt>, end: Stmt) -> Option<Box<Expr>> {
    let has_value = has_value(&end);
    match end {
        Stmt::If {
            cond,
            then_blk,
            else_blk: Some(else_blk),
            span,
        } if has_value => Some(Box::new(Expr::IfExpr {
            cond: Box::new(cond),
            then_blk,
            else_blk,
            span,
        })),
        end => {
            stmts.push(end);
            None
        }
    }
}

/// `place[key]` where `place` is more than a variable or a field of one. An `LValue` has no form for
/// it.
fn is_nested_element(e: &Expr) -> bool {
    let Expr::MethodCallExpr {
        receiver, method, ..
    } = e
    else {
        return false;
    };
    let of_variable =
        matches!(&**receiver, Expr::FieldAccess { expr, .. } if matches!(**expr, Expr::Var(..)));
    method == "$index" && !of_variable
}

/// Whether `e` names something that is stored.
fn is_place(e: &Expr) -> bool {
    match e {
        Expr::Var(..) | Expr::TableIndex { .. } => true,
        Expr::FieldAccess { expr, .. } => is_place(expr),
        Expr::MethodCallExpr {
            receiver, method, ..
        } => method == "$index" && is_place(receiver),
        _ => false,
    }
}

/// `target op value` for a nested element. `check_compound_target` made sure that the parts of a
/// compound target can run twice.
fn set_element(target: Expr, op: AssignOp, value: Expr, span: Span) -> Result<Stmt, ParseError> {
    let old = (op != AssignOp::Assign).then(|| Box::new(target.clone()));
    let Expr::MethodCallExpr {
        receiver, mut args, ..
    } = target
    else {
        unreachable!("a nested element")
    };
    if !is_place(&receiver) {
        return Err(ParseError {
            message: "invalid assignment target".into(),
            span: receiver.span(),
        });
    }
    let value = match old {
        Some(lhs) => Expr::Binary {
            op: if op == AssignOp::AddAssign {
                BinOp::Add
            } else {
                BinOp::Sub
            },
            lhs,
            rhs: Box::new(value),
            span,
        },
        None => value,
    };
    args.push(CallArg::read(value));
    Ok(Stmt::ExprStmt {
        expr: Expr::MethodCallExpr {
            receiver,
            method: "$set".into(),
            args,
            span,
        },
        span,
    })
}

// Desugaring reads the target before the RHS and evaluates its key again on store.
// A call can change a table even without receiving it as an explicit argument.
pub(crate) fn stable_operand(expr: &Expr) -> bool {
    match expr {
        Expr::Var(..)
        | Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..) => true,
        Expr::FieldAccess { expr, .. }
        | Expr::Unary { expr, .. }
        | Expr::TableIndex { key: expr, .. } => stable_operand(expr),
        Expr::Binary { lhs, rhs, .. } => stable_operand(lhs) && stable_operand(rhs),
        Expr::MethodCallExpr {
            receiver,
            method,
            args,
            ..
        } if method == "$index" => stable_operand(receiver) && stable_operand(&args[0].expr),
        _ => false,
    }
}

fn check_compound_target(lhs: &Expr, op: &TokenKind, rhs: &Expr) -> Result<(), ParseError> {
    let base = match lhs {
        Expr::FieldAccess { expr, .. } => expr.as_ref(),
        other => other,
    };
    let key = match base {
        Expr::TableIndex { key, .. } => key.as_ref(),
        Expr::MethodCallExpr { method, .. } if method == "$index" => base,
        _ => return Ok(()),
    };
    {
        // Native indexed += and -= evaluate the key once, then RHS, then read.
        if matches!(op, TokenKind::PlusEq | TokenKind::MinusEq) && !is_nested_element(base) {
            return Ok(());
        }
        for operand in [key, rhs] {
            if !stable_operand(operand) {
                return Err(ParseError {
                        message: "indexed compound assignment requires a simple key and value; evaluate complex expressions in let bindings first".into(),
                        span: operand.span(),
                    });
            }
        }
    }
    Ok(())
}
