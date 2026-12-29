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
    let mut p = Parser { tokens, pos: 0 };
    p.parse_module()
}

pub fn parse_expr_str(src: &str) -> Result<Expr, ParseError> {
    let tokens = tokenize(src).map_err(|e| ParseError {
        message: e.message,
        span: e.span,
    })?;
    let mut p = Parser { tokens, pos: 0 };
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
    let mut p = Parser { tokens, pos: 0 };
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
}

impl Parser {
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

    fn parse_module(&mut self) -> Result<Module, ParseError> {
        let name = if self.eat(&TokenKind::Module) {
            let (n, _) = self.expect_ident("module name")?;
            let _ = self.eat(&TokenKind::Semi);
            n
        } else {
            "main".to_string()
        };

        let mut imports = Vec::new();
        while self.eat(&TokenKind::Import) {
            let (imp, _) = self.expect_ident("imported module name")?;
            let _ = self.eat(&TokenKind::Semi);
            imports.push(imp);
        }

        let mut items = Vec::new();
        let mut public_symbols = std::collections::BTreeSet::new();
        let mut private_symbols = std::collections::BTreeSet::new();
        while !self.check(&TokenKind::Eof) {
            let (vis, mut item) = self.parse_item_with_visibility()?;
            if let Some(sym) = item_top_symbol_name(&item) {
                match vis {
                    1 => {
                        public_symbols.insert(sym);
                    }
                    2 => {
                        private_symbols.insert(sym);
                    }
                    _ => {}
                }
            }
            let mod_origin = Some(name.clone());
            match &mut item {
                Item::Struct(s) => s.origin_module = mod_origin,
                Item::Fn(f) => {
                    f.is_priv = vis == 2;
                    f.origin_module = mod_origin;
                }
                Item::ExternFn(ef) => {
                    ef.is_priv = vis == 2;
                    ef.origin_module = mod_origin;
                }
                Item::Impl(im) => {
                    for mf in &mut im.methods {
                        mf.origin_module = mod_origin.clone();
                    }
                }
                _ => {}
            }
            items.push(item);
        }
        Ok(Module {
            name,
            imports,
            items,
            public_symbols,
            private_symbols,
            visibility_violations: Vec::new(),
        })
    }

    /// Returns `(vis, item)` where `vis`: 0 = default, 1 = `pub`, 2 = `priv`.
    fn parse_item_with_visibility(&mut self) -> Result<(u8, Item), ParseError> {
        let mut vis = 0u8;
        if let TokenKind::Ident(ref kw) = self.peek().kind {
            if kw == "pub" {
                self.bump();
                vis = 1;
            } else if kw == "priv" {
                self.bump();
                vis = 2;
            }
        }
        let item = self.parse_item()?;
        Ok((vis, item))
    }

    fn parse_item(&mut self) -> Result<Item, ParseError> {
        let mut tier = Tier::Shared;
        let mut memo = false;
        while let TokenKind::AtIdent(name) = self.peek().kind.clone() {
            let span = self.bump().span;
            match name.as_str() {
                "server" => tier = Tier::Server,
                "client" => tier = Tier::Client,
                "edge" => tier = Tier::Edge,
                "gpu" => tier = Tier::Gpu,
                "memo" => memo = true,
                _ => {
                    return Err(ParseError {
                        message: format!("unknown annotation '@{}'", name),
                        span,
                    });
                }
            }
        }
        let durable = self.eat(&TokenKind::Durable);
        let reactive = self.eat(&TokenKind::Reactive);

        match self.peek().kind {
            TokenKind::Struct => {
                if durable || reactive || tier != Tier::Shared {
                    return Err(ParseError {
                        message: "struct cannot have tier/durable/reactive modifiers".into(),
                        span: self.peek().span,
                    });
                }
                Ok(Item::Struct(self.parse_struct()?))
            }
            TokenKind::Table => {
                if reactive {
                    return Err(ParseError {
                        message: "table cannot be marked reactive".into(),
                        span: self.peek().span,
                    });
                }
                Ok(Item::Table(self.parse_table(tier, durable)?))
            }
            TokenKind::Typestate => {
                if durable || reactive || tier != Tier::Shared {
                    return Err(ParseError {
                        message: "typestate cannot have tier/durable/reactive modifiers".into(),
                        span: self.peek().span,
                    });
                }
                Ok(Item::Typestate(self.parse_typestate(true)?))
            }
            TokenKind::Enum => {
                if durable || reactive || tier != Tier::Shared {
                    return Err(ParseError {
                        message: "enum cannot have tier/durable/reactive modifiers".into(),
                        span: self.peek().span,
                    });
                }
                Ok(Item::Typestate(self.parse_typestate(false)?))
            }
            TokenKind::Effect => Ok(Item::Effect(self.parse_effect()?)),
            TokenKind::Test => Ok(Item::Test(self.parse_test()?)),
            TokenKind::Extern => Ok(Item::ExternFn(self.parse_extern_fn()?)),
            TokenKind::Ident(ref kw) if kw == "type" => {
                Ok(Item::TypeAlias(self.parse_type_alias()?))
            }
            TokenKind::Ident(ref kw) if kw == "trait" => Ok(Item::Trait(self.parse_trait()?)),
            TokenKind::Ident(ref kw) if kw == "impl" => Ok(Item::Impl(self.parse_impl()?)),
            TokenKind::Fn => {
                if durable {
                    return Err(ParseError {
                        message: "fn cannot be marked durable".into(),
                        span: self.peek().span,
                    });
                }
                Ok(Item::Fn(self.parse_fn(tier, reactive, memo)?))
            }
            _ => Err(ParseError {
                message: format!(
                    "expected top-level item (struct, table, typestate, fn), found {:?}",
                    self.peek().kind
                ),
                span: self.peek().span,
            }),
        }
    }

    fn parse_fields(&mut self) -> Result<Vec<FieldDef>, ParseError> {
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let mut is_priv = false;
            if let TokenKind::Ident(ref kw) = self.peek().kind {
                if kw == "priv" {
                    self.bump();
                    is_priv = true;
                } else if kw == "pub" {
                    self.bump();
                }
            }
            let (name, span) = self.expect_ident("field name")?;
            self.expect(&TokenKind::Colon, "':'")?;
            let ty = self.parse_type()?;
            fields.push(FieldDef {
                name,
                ty,
                is_priv,
                span,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(fields)
    }

    fn parse_type_alias(&mut self) -> Result<RefinementTypeDef, ParseError> {
        let start = self.bump().span; // contextual `type`
        let (name, _) = self.expect_ident("refinement type name")?;
        self.expect(&TokenKind::Eq, "'='")?;
        let base_ty = self.parse_type()?;
        let predicate = if matches!(&self.peek().kind, TokenKind::Ident(w) if w == "where") {
            self.bump();
            self.parse_expr()?
        } else {
            Expr::BoolLit(true, start)
        };
        let _ = self.eat(&TokenKind::Semi);
        Ok(RefinementTypeDef {
            name,
            base_ty,
            predicate,
            span: start,
        })
    }

    fn parse_trait(&mut self) -> Result<TraitDef, ParseError> {
        let span = self.bump().span; // contextual `trait`
        let (name, _) = self.expect_ident("trait name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut methods = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            if matches!(self.peek().kind, TokenKind::Ident(ref kw) if kw == "pub" || kw == "priv") {
                self.bump();
            }
            let mspan = self.expect(&TokenKind::Fn, "'fn'")?.span;
            let (mname, _) = self.expect_ident("trait method name")?;
            self.expect(&TokenKind::LParen, "'('")?;
            let mut params = Vec::new();
            while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                let pspan = self.peek().span;
                let mode = if self.eat(&TokenKind::Mut) {
                    ParamMode::Mut
                } else if self.eat(&TokenKind::Take) {
                    ParamMode::Take
                } else {
                    ParamMode::Read
                };
                let (pname, _) = self.expect_ident("parameter name")?;
                let pty = if pname == "self" && !self.check(&TokenKind::Colon) {
                    TypeExpr::Named("Self".into())
                } else {
                    self.expect(&TokenKind::Colon, "':'")?;
                    self.parse_type()?
                };
                params.push(Param {
                    mode,
                    name: pname,
                    ty: pty,
                    span: pspan,
                });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen, "')'")?;
            let ret_ty = if self.eat(&TokenKind::Arrow) {
                self.parse_type()?
            } else {
                TypeExpr::Unit
            };
            let _ = self.eat(&TokenKind::Semi);
            methods.push(TraitMethodSig {
                name: mname,
                params,
                ret_ty,
                span: mspan,
            });
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(TraitDef {
            name,
            methods,
            span,
        })
    }

    fn parse_impl(&mut self) -> Result<ImplDef, ParseError> {
        let span = self.bump().span; // contextual `impl`
        let type_params = self.parse_type_params_opt()?;
        let fspan = self.peek().span;
        let first_ty = self.parse_single_type()?.display();
        let (trait_name, target_ty) = if self.eat(&TokenKind::For) {
            let tgt = self.parse_single_type()?.display();
            (first_ty, tgt)
        } else if self.check(&TokenKind::LBrace) {
            (String::new(), first_ty)
        } else {
            return Err(ParseError {
                message: format!(
                    "expected 'for' or '{{' in impl block, found {:?}",
                    self.peek().kind
                ),
                span: fspan,
            });
        };
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut methods = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let mut is_priv = false;
            if let TokenKind::Ident(ref kw) = self.peek().kind {
                if kw == "priv" {
                    self.bump();
                    is_priv = true;
                } else if kw == "pub" {
                    self.bump();
                }
            }
            let mspan = self.expect(&TokenKind::Fn, "'fn'")?.span;
            let (mname, _) = self.expect_ident("impl method name")?;
            self.expect(&TokenKind::LParen, "'('")?;
            let mut params = Vec::new();
            while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                let pspan = self.peek().span;
                let mode = if self.eat(&TokenKind::Mut) {
                    ParamMode::Mut
                } else if self.eat(&TokenKind::Take) {
                    ParamMode::Take
                } else {
                    ParamMode::Read
                };
                let (pname, _) = self.expect_ident("parameter name")?;
                let pty = if pname == "self" && !self.check(&TokenKind::Colon) {
                    TypeExpr::Named(target_ty.clone())
                } else {
                    self.expect(&TokenKind::Colon, "':'")?;
                    self.parse_type()?
                };
                params.push(Param {
                    mode,
                    name: pname,
                    ty: pty,
                    span: pspan,
                });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen, "')'")?;
            let ret_ty = if self.eat(&TokenKind::Arrow) {
                self.parse_type()?
            } else {
                TypeExpr::Unit
            };
            let uses = if self.eat(&TokenKind::Uses) {
                self.parse_ident_brace_list()?
            } else {
                Vec::new()
            };
            let body = self.parse_block()?;
            methods.push(FnDef {
                tier: Tier::Shared,
                reactive: false,
                memo: false,
                is_priv,
                origin_module: None,
                name: mname,
                type_params: Vec::new(),
                type_bounds: Vec::new(),
                params,
                ret_ty,
                uses,
                fails: Vec::new(),
                requires: Vec::new(),
                ensures_bind: None,
                ensures: Vec::new(),
                decreases: None,
                body,
                span: mspan,
            });
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(ImplDef {
            type_params,
            trait_name,
            target_ty,
            methods,
            span,
        })
    }

    fn parse_struct(&mut self) -> Result<StructDef, ParseError> {
        let span = self.expect(&TokenKind::Struct, "'struct'")?.span;
        let (name, _) = self.expect_ident("struct name")?;
        let type_params = self.parse_type_params_opt()?;
        let fields = self.parse_fields()?;
        Ok(StructDef {
            name,
            type_params,
            fields,
            origin_module: None,
            span,
        })
    }

    fn parse_table(&mut self, tier: Tier, durable: bool) -> Result<TableDef, ParseError> {
        let span = self.expect(&TokenKind::Table, "'table'")?.span;
        let (name, _) = self.expect_ident("table name")?;
        let fields = self.parse_fields()?;
        Ok(TableDef {
            tier,
            durable,
            name,
            fields,
            span,
        })
    }

    fn parse_typestate(&mut self, is_linear: bool) -> Result<TypestateDef, ParseError> {
        let span = if is_linear {
            self.expect(&TokenKind::Typestate, "'typestate'")?.span
        } else {
            self.expect(&TokenKind::Enum, "'enum'")?.span
        };
        let (name, _) = self.expect_ident(if is_linear {
            "typestate name"
        } else {
            "enum name"
        })?;
        let type_params = self.parse_type_params_opt()?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut variants = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (vname, vspan) = self.expect_ident("state variant name")?;
            let fields = if self.check(&TokenKind::LBrace) {
                self.parse_fields()?
            } else {
                Vec::new()
            };
            variants.push(StateVariant {
                name: vname,
                fields,
                span: vspan,
            });
            let _ = self.eat(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(TypestateDef {
            name,
            type_params,
            is_linear,
            variants,
            span,
        })
    }

    fn parse_effect(&mut self) -> Result<EffectDef, ParseError> {
        let span = self.expect(&TokenKind::Effect, "'effect'")?.span;
        let (name, _) = self.expect_ident("effect name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut ops = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let ospan = self.expect(&TokenKind::Fn, "'fn'")?.span;
            let (oname, _) = self.expect_ident("effect op name")?;
            self.expect(&TokenKind::LParen, "'('")?;
            let mut params = Vec::new();
            while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                let pspan = self.peek().span;
                let (pname, _) = self.expect_ident("parameter name")?;
                self.expect(&TokenKind::Colon, "':'")?;
                let pty = self.parse_type()?;
                params.push(Param {
                    mode: ParamMode::Read,
                    name: pname,
                    ty: pty,
                    span: pspan,
                });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen, "')'")?;
            let ret_ty = if self.eat(&TokenKind::Arrow) {
                self.parse_type()?
            } else {
                TypeExpr::Unit
            };
            let _ = self.eat(&TokenKind::Semi);
            ops.push(EffectOpDef {
                name: oname,
                params,
                ret_ty,
                span: ospan,
            });
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(EffectDef { name, ops, span })
    }

    fn parse_test(&mut self) -> Result<TestDef, ParseError> {
        let span = self.expect(&TokenKind::Test, "'test'")?.span;
        let name = match self.peek().kind.clone() {
            TokenKind::Str(s) => {
                self.bump();
                s
            }
            TokenKind::Ident(s) => {
                self.bump();
                s
            }
            other => {
                return Err(ParseError {
                    message: format!("expected test name string or ident, found {:?}", other),
                    span: self.peek().span,
                });
            }
        };
        let body = self.parse_block()?;
        Ok(TestDef { name, body, span })
    }

    fn parse_type(&mut self) -> Result<TypeExpr, ParseError> {
        let first = self.parse_single_type()?;
        if self.check(&TokenKind::Pipe) {
            let mut items = vec![first];
            while self.eat(&TokenKind::Pipe) {
                items.push(self.parse_single_type()?);
            }
            Ok(TypeExpr::Union(items))
        } else {
            Ok(first)
        }
    }

    fn parse_single_type(&mut self) -> Result<TypeExpr, ParseError> {
        let (mut name, _span) = self.expect_ident("type name")?;
        if self.eat(&TokenKind::ColonColon) {
            let (sub, _) = self.expect_ident("qualified type name")?;
            name = format!("{}::{}", name, sub);
        }
        match name.as_str() {
            "i64" => Ok(TypeExpr::I64),
            "u64" => Ok(TypeExpr::U64),
            "f64" => Ok(TypeExpr::F64),
            "bool" => Ok(TypeExpr::Bool),
            "str" => Ok(TypeExpr::Str),
            "unit" => Ok(TypeExpr::Unit),
            "Key" => {
                self.expect(&TokenKind::Lt, "'<'")?;
                let (tbl, _) = self.expect_ident("table name")?;
                self.expect_gt()?;
                Ok(TypeExpr::Key(tbl))
            }
            "Secret" => {
                self.expect(&TokenKind::Lt, "'<'")?;
                let (owner, _) = self.expect_ident("owner label")?;
                self.expect(&TokenKind::Comma, "','")?;
                let inner = self.parse_type()?;
                self.expect_gt()?;
                Ok(TypeExpr::Secret(owner, Box::new(inner)))
            }
            "Tainted" => {
                self.expect(&TokenKind::Lt, "'<'")?;
                let inner = self.parse_type()?;
                self.expect_gt()?;
                Ok(TypeExpr::Tainted(Box::new(inner)))
            }
            "Vec" => {
                if self.eat(&TokenKind::Lt) {
                    let inner = self.parse_type()?;
                    self.expect_gt()?;
                    if inner == TypeExpr::U64 {
                        Ok(TypeExpr::Named("Vec".into()))
                    } else {
                        Ok(TypeExpr::Named(format!("Vec<{}>", inner.display())))
                    }
                } else {
                    Ok(TypeExpr::Named("Vec".into()))
                }
            }
            "Map" => {
                if self.eat(&TokenKind::Lt) {
                    let k = self.parse_type()?;
                    self.expect(&TokenKind::Comma, "','")?;
                    let v = self.parse_type()?;
                    self.expect_gt()?;
                    if k == TypeExpr::U64 && v == TypeExpr::U64 {
                        Ok(TypeExpr::Named("Map".into()))
                    } else {
                        Ok(TypeExpr::Named(format!(
                            "Map<{},{}>",
                            k.display(),
                            v.display()
                        )))
                    }
                } else {
                    Ok(TypeExpr::Named("Map".into()))
                }
            }
            "Channel" => {
                if self.eat(&TokenKind::Lt) {
                    let inner = self.parse_type()?;
                    self.expect_gt()?;
                    if inner == TypeExpr::U64 {
                        Ok(TypeExpr::Named("Channel".into()))
                    } else {
                        Ok(TypeExpr::Named(format!("Channel<{}>", inner.display())))
                    }
                } else {
                    Ok(TypeExpr::Named("Channel".into()))
                }
            }
            _ => {
                if self.eat(&TokenKind::Lt) {
                    let mut args = Vec::new();
                    loop {
                        args.push(self.parse_type()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect_gt()?;
                    if args.len() == 1 {
                        if let TypeExpr::Named(ref single) = args[0] {
                            if !single.contains('<') && !single.contains("::") {
                                return Ok(TypeExpr::Typestate(name, single.clone()));
                            }
                        }
                    }
                    let joined = args
                        .iter()
                        .map(|t| t.display())
                        .collect::<Vec<_>>()
                        .join(",");
                    Ok(TypeExpr::Named(format!("{}<{}>", name, joined)))
                } else {
                    Ok(TypeExpr::Named(name))
                }
            }
        }
    }

    fn parse_ident_brace_list(&mut self) -> Result<Vec<String>, ParseError> {
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut items = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (name, _) = self.expect_ident("identifier")?;
            items.push(name);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(items)
    }

    fn parse_clause_list(&mut self) -> Result<Vec<Expr>, ParseError> {
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut exprs = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            exprs.push(self.parse_expr()?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(exprs)
    }

    fn parse_extern_fn(&mut self) -> Result<ExternFnDef, ParseError> {
        let span = self.expect(&TokenKind::Extern, "'extern'")?.span;
        self.expect(&TokenKind::Fn, "'fn'")?;
        let (name, _) = self.expect_ident("extern function name")?;
        self.expect(&TokenKind::LParen, "'('")?;
        let mut params = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            let pspan = self.peek().span;
            let (pname, _) = self.expect_ident("parameter name")?;
            self.expect(&TokenKind::Colon, "':'")?;
            let pty = self.parse_type()?;
            params.push(Param {
                mode: ParamMode::Read,
                name: pname,
                ty: pty,
                span: pspan,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "')'")?;
        let ret_ty = if self.eat(&TokenKind::Arrow) {
            self.parse_type()?
        } else {
            TypeExpr::Unit
        };
        let uses = if self.eat(&TokenKind::Uses) {
            self.expect(&TokenKind::LBrace, "'{'")?;
            let mut effs = Vec::new();
            while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
                let (eff, _) = self.expect_ident("effect name")?;
                effs.push(eff);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBrace, "'}'")?;
            Some(effs)
        } else {
            None
        };
        let _ = self.eat(&TokenKind::Semi);
        Ok(ExternFnDef {
            name,
            params,
            ret_ty,
            uses,
            trusted_stdlib: false,
            is_priv: false,
            origin_module: None,
            span,
        })
    }

    fn parse_fn(&mut self, tier: Tier, reactive: bool, memo: bool) -> Result<FnDef, ParseError> {
        let span = self.expect(&TokenKind::Fn, "'fn'")?.span;
        let (name, _) = self.expect_ident("function name")?;
        let mut type_params = Vec::new();
        let mut type_bounds = Vec::new();
        if self.eat(&TokenKind::Lt) {
            while !self.check(&TokenKind::Gt)
                && !self.check(&TokenKind::Shr)
                && !self.check(&TokenKind::Eof)
            {
                let (tp, _) = self.expect_ident("type parameter")?;
                if self.eat(&TokenKind::Colon) {
                    loop {
                        let (tr_name, _) = self.expect_ident("trait bound name")?;
                        type_bounds.push((tp.clone(), tr_name));
                        if !self.eat(&TokenKind::Plus) {
                            break;
                        }
                    }
                }
                type_params.push(tp);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect_gt()?;
        }
        self.expect(&TokenKind::LParen, "'('")?;
        let mut params = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            let pspan = self.peek().span;
            let mode = if self.eat(&TokenKind::Mut) {
                ParamMode::Mut
            } else if self.eat(&TokenKind::Take) {
                ParamMode::Take
            } else {
                ParamMode::Read
            };
            let (pname, _) = self.expect_ident("parameter name")?;
            self.expect(&TokenKind::Colon, "':'")?;
            let pty = self.parse_type()?;
            params.push(Param {
                mode,
                name: pname,
                ty: pty,
                span: pspan,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "')'")?;

        let ret_ty = if self.eat(&TokenKind::Arrow) {
            self.parse_type()?
        } else {
            TypeExpr::Unit
        };

        let mut uses = Vec::new();
        let mut fails = Vec::new();
        let mut requires = Vec::new();
        let mut ensures_bind = None;
        let mut ensures = Vec::new();

        let mut decreases = None;

        loop {
            if self.eat(&TokenKind::Uses) {
                uses.extend(self.parse_ident_brace_list()?);
            } else if self.eat(&TokenKind::Fails) {
                fails.extend(self.parse_ident_brace_list()?);
            } else if self.eat(&TokenKind::Requires) {
                requires.extend(self.parse_clause_list()?);
            } else if self.eat(&TokenKind::Ensures) {
                if self.eat(&TokenKind::Pipe) {
                    let (b, _) = self.expect_ident("ensures result binding")?;
                    self.expect(&TokenKind::Pipe, "'|'")?;
                    ensures_bind = Some(b);
                }
                ensures.extend(self.parse_clause_list()?);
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
        Ok(FnDef {
            tier,
            reactive,
            memo,
            is_priv: false,
            origin_module: None,
            name,
            type_params,
            type_bounds,
            params,
            ret_ty,
            uses,
            fails,
            requires,
            ensures_bind,
            ensures,
            decreases,
            body,
            span,
        })
    }

    fn parse_block(&mut self) -> Result<Block, ParseError> {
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
                    // Check assignment operator
                    if matches!(
                        self.peek().kind,
                        TokenKind::Eq | TokenKind::PlusEq | TokenKind::MinusEq
                    ) {
                        let op_tok = self.bump();
                        let op = match op_tok.kind {
                            TokenKind::Eq => AssignOp::Assign,
                            TokenKind::PlusEq => AssignOp::AddAssign,
                            TokenKind::MinusEq => AssignOp::SubAssign,
                            _ => unreachable!(),
                        };
                        let target = self.expr_to_lvalue(expr)?;
                        let value = self.parse_expr()?;
                        self.expect(&TokenKind::Semi, "';'")?;
                        stmts.push(Stmt::Assign {
                            target,
                            op,
                            value,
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

    fn expr_to_lvalue(&self, expr: Expr) -> Result<LValue, ParseError> {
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

    fn parse_let(&mut self) -> Result<Stmt, ParseError> {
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

    fn parse_return(&mut self) -> Result<Stmt, ParseError> {
        let span = self.expect(&TokenKind::Return, "'return'")?.span;
        let value = if self.check(&TokenKind::Semi) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        self.expect(&TokenKind::Semi, "';'")?;
        Ok(Stmt::Return { value, span })
    }

    fn parse_fail(&mut self) -> Result<Stmt, ParseError> {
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

    fn parse_if_stmt(&mut self) -> Result<Stmt, ParseError> {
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

    fn parse_while(&mut self) -> Result<Stmt, ParseError> {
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

    fn parse_for_range(&mut self) -> Result<Stmt, ParseError> {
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

    fn parse_par_for(&mut self) -> Result<Stmt, ParseError> {
        let span = self.bump().span; // consume contextual `par_for`
        let (var, _) = self.expect_ident("parallel loop variable")?;
        self.expect(&TokenKind::In, "'in'")?;
        let start = self.parse_expr()?;
        self.expect(&TokenKind::DotDot, "'..'")?;
        let end = self.parse_expr()?;
        let body = self.parse_block()?;
        Ok(Stmt::ParFor {
            var,
            start,
            end,
            body,
            span,
        })
    }

    fn parse_parallel(&mut self) -> Result<Stmt, ParseError> {
        let span = self.bump().span; // consume contextual `parallel`
        let body = self.parse_block()?;
        Ok(Stmt::Parallel { body, span })
    }

    // Expressions with precedence climbing
    fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_and()?;
        while self.eat(&TokenKind::OrOr) {
            let rhs = self.parse_and()?;
            let span = lhs.span();
            lhs = Expr::Binary {
                op: BinOp::Or,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_bitor()?;
        while self.eat(&TokenKind::AndAnd) {
            let rhs = self.parse_bitor()?;
            let span = lhs.span();
            lhs = Expr::Binary {
                op: BinOp::And,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_bitor(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_bitxor()?;
        while self.eat(&TokenKind::Pipe) {
            let rhs = self.parse_bitxor()?;
            let span = lhs.span();
            lhs = Expr::Binary {
                op: BinOp::BitOr,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_bitxor(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_bitand()?;
        while self.eat(&TokenKind::Caret) {
            let rhs = self.parse_bitand()?;
            let span = lhs.span();
            lhs = Expr::Binary {
                op: BinOp::BitXor,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_bitand(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_cmp()?;
        while self.eat(&TokenKind::Amp) {
            let rhs = self.parse_cmp()?;
            let span = lhs.span();
            lhs = Expr::Binary {
                op: BinOp::BitAnd,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_cmp(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_shift()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::EqEq => BinOp::Eq,
                TokenKind::BangEq => BinOp::Ne,
                TokenKind::Lt => BinOp::Lt,
                TokenKind::Le => BinOp::Le,
                TokenKind::Gt => BinOp::Gt,
                TokenKind::Ge => BinOp::Ge,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_shift()?;
            let span = lhs.span();
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_shift(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_add()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Shl => BinOp::Shl,
                TokenKind::Shr => BinOp::Shr,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_add()?;
            let span = lhs.span();
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_add(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_mul()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                TokenKind::PlusPct => BinOp::WrapAdd,
                TokenKind::MinusPct => BinOp::WrapSub,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_mul()?;
            let span = lhs.span();
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Star => BinOp::Mul,
                TokenKind::StarPct => BinOp::WrapMul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::Percent => BinOp::Mod,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_unary()?;
            let span = lhs.span();
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        match self.peek().kind {
            TokenKind::Minus => {
                let span = self.bump().span;
                let expr = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(expr),
                    span,
                })
            }
            TokenKind::Bang => {
                let span = self.bump().span;
                let expr = self.parse_unary()?;
                Ok(Expr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(expr),
                    span,
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, ParseError> {
        let mut expr = self.parse_primary()?;
        loop {
            if self.eat(&TokenKind::Dot) {
                let (field, fspan) = self.expect_ident("field or method name")?;
                // Built-in numeric type constants: u64.MAX, i64.MAX, i64.MIN
                if let Expr::Var(ref base_name, bspan) = expr {
                    match (base_name.as_str(), field.as_str()) {
                        ("u64", "MAX") => {
                            expr = Expr::IntLit(u64::MAX as i128, bspan);
                            continue;
                        }
                        ("u64", "MIN") => {
                            expr = Expr::IntLit(0, bspan);
                            continue;
                        }
                        ("i64", "MAX") => {
                            expr = Expr::IntLit(i64::MAX as i128, bspan);
                            continue;
                        }
                        ("i64", "MIN") => {
                            expr = Expr::IntLit(i64::MIN as i128, bspan);
                            continue;
                        }
                        _ => {}
                    }
                }
                // Check VariantLit: `Payment.Settled { ... }` or unit enum variant `Shape.Empty`
                if let Expr::Var(ref base_name, bspan) = expr {
                    let last_seg = base_name.rsplit("::").next().unwrap_or(base_name);
                    let upper_base = last_seg
                        .chars()
                        .next()
                        .map(|c| c.is_uppercase())
                        .unwrap_or(false);
                    let upper_field = field
                        .chars()
                        .next()
                        .map(|c| c.is_uppercase())
                        .unwrap_or(false);
                    if upper_base && upper_field && !self.check(&TokenKind::LParen) {
                        let fields = if self.check(&TokenKind::LBrace) {
                            self.parse_struct_field_inits()?
                        } else {
                            Vec::new()
                        };
                        expr = Expr::VariantLit {
                            typestate: base_name.clone(),
                            variant: field,
                            fields,
                            span: bspan,
                        };
                        continue;
                    }
                    if self.check(&TokenKind::LParen) {
                        let args = self.parse_call_args()?;
                        expr = Expr::MethodCall {
                            receiver: base_name.clone(),
                            method: field,
                            args,
                            span: bspan,
                        };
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
                        span: rspan,
                    };
                    continue;
                }
                expr = Expr::FieldAccess {
                    expr: Box::new(expr),
                    field,
                    span: fspan,
                };
            } else if self.check(&TokenKind::LBracket) {
                if let Expr::Var(table, tspan) = expr {
                    self.bump();
                    let key = self.parse_expr()?;
                    self.expect(&TokenKind::RBracket, "']'")?;
                    expr = Expr::TableIndex {
                        table,
                        key: Box::new(key),
                        span: tspan,
                    };
                } else {
                    break;
                }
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

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>, ParseError> {
        self.expect(&TokenKind::LParen, "'('")?;
        let mut args = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            let aspan = self.peek().span;
            let mode = if self.eat(&TokenKind::Mut) {
                ParamMode::Mut
            } else if self.eat(&TokenKind::Take) {
                ParamMode::Take
            } else {
                ParamMode::Read
            };
            let expr = self.parse_expr()?;
            args.push(CallArg {
                mode,
                expr,
                span: aspan,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "')'")?;
        Ok(args)
    }

    fn parse_struct_field_inits(&mut self) -> Result<Vec<(String, Expr)>, ParseError> {
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (fname, _) = self.expect_ident("field name")?;
            self.expect(&TokenKind::Colon, "':'")?;
            let val = self.parse_expr()?;
            fields.push((fname, val));
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(fields)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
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
            TokenKind::Match => self.parse_match(),
            TokenKind::If => {
                self.bump();
                let cond = self.parse_expr()?;
                let then_blk = self.parse_block()?;
                self.expect(&TokenKind::Else, "'else'")?;
                let else_blk = self.parse_block()?;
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
                while !self.check(&TokenKind::Pipe) && !self.check(&TokenKind::Eof) {
                    let (pname, _) = self.expect_ident("closure parameter")?;
                    params.push(pname);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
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
            TokenKind::LParen => {
                self.bump();
                if self.eat(&TokenKind::RParen) {
                    return Ok(Expr::UnitLit(tok.span));
                }
                let inner = self.parse_expr()?;
                self.expect(&TokenKind::RParen, "')'")?;
                Ok(inner)
            }
            TokenKind::LBracket => {
                self.bump();
                let mut elems = Vec::new();
                while !self.check(&TokenKind::RBracket) && !self.check(&TokenKind::Eof) {
                    elems.push(self.parse_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket, "']'")?;
                Ok(Expr::VecLit {
                    elems,
                    span: tok.span,
                })
            }
            TokenKind::Ident(mut name) => {
                self.bump();
                if self.eat(&TokenKind::ColonColon) {
                    let (sub, _) = self.expect_ident("qualified symbol name")?;
                    name = format!("{}::{}", name, sub);
                }
                let is_upper_head = name
                    .rsplit("::")
                    .next()
                    .unwrap_or(&name)
                    .chars()
                    .next()
                    .map(|c| c.is_uppercase())
                    .unwrap_or(false);
                if is_upper_head && self.check(&TokenKind::Lt) {
                    if let Some(targs) = self.try_parse_expr_type_args() {
                        if name == "Channel" && targs == "u64" {
                            // canonical `Channel`
                        } else if name == "Map" && targs == "u64,u64" {
                            // canonical `Map`
                        } else if name == "Vec" && targs == "u64" {
                            // canonical `Vec`
                        } else {
                            name = format!("{}<{}>", name, targs);
                        }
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
                if name == "f" {
                    if let TokenKind::Str(raw) = self.peek().kind.clone() {
                        let s_span = self.peek().span;
                        if s_span.line == tok.span.line && s_span.col == tok.span.col + 1 {
                            self.bump();
                            let parts = parse_format_string_parts(&raw, s_span)?;
                            return Ok(Expr::FormatStr {
                                parts,
                                span: tok.span,
                            });
                        }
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
                // Struct literal: CapitalizedIdent { field: val, ... } or Pair<u64, f64> { ... }
                if self.check(&TokenKind::LBrace) && is_upper_head && self.looks_like_struct_lit() {
                    let fields = self.parse_struct_field_inits()?;
                    return Ok(Expr::StructLit {
                        name,
                        fields,
                        span: tok.span,
                    });
                }
                Ok(Expr::Var(name, tok.span))
            }
            _ => Err(ParseError {
                message: format!("unexpected token {:?} in expression", tok.kind),
                span: tok.span,
            }),
        }
    }

    fn looks_like_struct_lit(&self) -> bool {
        // `{ }` or `{ ident : ... }`
        matches!(
            (&self.peek_n(1).kind, &self.peek_n(2).kind),
            (TokenKind::RBrace, _) | (TokenKind::Ident(_), TokenKind::Colon)
        )
    }

    fn parse_handle(&mut self) -> Result<Expr, ParseError> {
        let span = self.expect(&TokenKind::Handle, "'handle'")?.span;
        let body = self.parse_expr()?;
        self.expect(&TokenKind::With, "'with'")?;
        let (effect, _) = self.expect_ident("effect name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut arms = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let aspan = self.peek().span;
            let (op_name, _) = self.expect_ident("effect op name")?;
            let mut params = Vec::new();
            if self.eat(&TokenKind::LParen) {
                while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                    let (p, _) = self.expect_ident("handler param")?;
                    params.push(p);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen, "')'")?;
            }
            self.expect(&TokenKind::FatArrow, "'=>'")?;
            let arm_body = self.parse_expr()?;
            arms.push(HandlerArm {
                op_name,
                params,
                body: arm_body,
                span: aspan,
            });
            let _ = self.eat(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(Expr::Handle {
            body: Box::new(body),
            effect,
            arms,
            span,
        })
    }

    fn parse_match(&mut self) -> Result<Expr, ParseError> {
        let span = self.expect(&TokenKind::Match, "'match'")?.span;
        let scrutinee = self.parse_expr()?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut arms = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let aspan = self.peek().span;
            let pattern = self.parse_pattern()?;
            let guard = if self.eat(&TokenKind::If) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect(&TokenKind::FatArrow, "'=>'")?;
            let body = self.parse_expr()?;
            arms.push(MatchArm {
                pattern,
                guard,
                body,
                span: aspan,
            });
            let _ = self.eat(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RBrace, "'}'")?;
        Ok(Expr::Match {
            scrutinee: Box::new(scrutinee),
            arms,
            span,
        })
    }

    fn parse_pattern(&mut self) -> Result<Pattern, ParseError> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Underscore => {
                self.bump();
                Ok(Pattern::Wildcard)
            }
            TokenKind::Int(v) => {
                self.bump();
                Ok(Pattern::Int(v))
            }
            TokenKind::True => {
                self.bump();
                Ok(Pattern::Bool(true))
            }
            TokenKind::False => {
                self.bump();
                Ok(Pattern::Bool(false))
            }
            TokenKind::Ident(mut ts) => {
                self.bump();
                if self.eat(&TokenKind::ColonColon) {
                    let (sub, _) = self.expect_ident("qualified enum/typestate name")?;
                    ts = format!("{}::{}", ts, sub);
                }
                if self.check(&TokenKind::If) || self.check(&TokenKind::FatArrow) {
                    return Ok(Pattern::Bind(ts));
                }
                let variant = if self.eat(&TokenKind::Lt) {
                    let mut targs = Vec::new();
                    loop {
                        targs.push(self.parse_type()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect_gt()?;
                    if self.eat(&TokenKind::Dot) {
                        let joined = targs
                            .iter()
                            .map(|t| t.display())
                            .collect::<Vec<_>>()
                            .join(",");
                        ts = format!("{}<{}>", ts, joined);
                        let (v, _) = self.expect_ident("enum variant")?;
                        v
                    } else {
                        if targs.len() != 1 {
                            return Err(ParseError {
                                message: "expected '.' after generic type arguments in pattern"
                                    .into(),
                                span: self.peek().span,
                            });
                        }
                        targs[0].display()
                    }
                } else {
                    self.expect(&TokenKind::Dot, "'<' or '.'")?;
                    let (v, _) = self.expect_ident("enum variant")?;
                    v
                };
                let bind = if self.eat(&TokenKind::LParen) {
                    let (b, _) = self.expect_ident("pattern binding")?;
                    self.expect(&TokenKind::RParen, "')'")?;
                    Some(b)
                } else {
                    None
                };
                Ok(Pattern::Variant {
                    typestate: ts,
                    variant,
                    bind,
                })
            }
            _ => Err(ParseError {
                message: format!("expected match pattern, found {:?}", tok.kind),
                span: tok.span,
            }),
        }
    }
}

fn parse_format_string_parts(raw: &str, span: Span) -> Result<Vec<FormatPart>, ParseError> {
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
            let mut expr_src = String::new();
            let mut depth = 1usize;
            while i < chars.len() && depth > 0 {
                if chars[i] == '{' {
                    depth += 1;
                    expr_src.push(chars[i]);
                } else if chars[i] == '}' {
                    depth -= 1;
                    if depth > 0 {
                        expr_src.push(chars[i]);
                    }
                } else {
                    expr_src.push(chars[i]);
                }
                i += 1;
            }
            if depth != 0 {
                return Err(ParseError {
                    message: "unterminated '{...}' inside format string".into(),
                    span,
                });
            }
            let e = parse_expr_str(&expr_src)?;
            parts.push(FormatPart::Expr(e));
        } else if chars[i] == '}' && i + 1 < chars.len() && chars[i + 1] == '}' {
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

fn item_top_symbol_name(it: &Item) -> Option<String> {
    match it {
        Item::Struct(s) => Some(s.name.clone()),
        Item::Table(t) => Some(t.name.clone()),
        Item::Typestate(ts) => Some(ts.name.clone()),
        Item::Effect(ef) => Some(ef.name.clone()),
        Item::Fn(f) => Some(f.name.clone()),
        Item::ExternFn(ef) => Some(ef.name.clone()),
        Item::TypeAlias(td) => Some(td.name.clone()),
        Item::Trait(tr) => Some(tr.name.clone()),
        Item::Test(_) | Item::Impl(_) => None,
    }
}

#[cfg(test)]
mod tests;
