//! Top-level module and item parsing (`struct`, `table`, `enum`/`typestate`, `trait`, `impl`, `fn`, `extern fn`, `effect`, `test`).

use super::{ParseError, Parser};
use crate::ast::*;
use crate::lexer::TokenKind;

impl Parser {
    pub(super) fn parse_module(&mut self) -> Result<Module, ParseError> {
        let pure = matches!(&self.peek().kind, TokenKind::Ident(word) if word == "pure");
        if pure {
            self.bump();
        }
        let name = if pure || self.check(&TokenKind::Module) {
            self.expect(&TokenKind::Module, "module")?;
            let (n, _) = self.expect_ident("module name")?;
            let _ = self.eat(&TokenKind::Semi);
            n
        } else {
            "main".to_string()
        };

        let mut imports = Vec::new();
        while self.eat(&TokenKind::Import) {
            let (mut imp, _) = self.expect_ident("imported module name")?;
            while self.eat(&TokenKind::ColonColon) {
                let (seg, _) = self.expect_ident("imported submodule name")?;
                imp = format!("{imp}::{seg}");
            }
            if matches!(self.peek().kind, TokenKind::Ident(ref kw) if kw == "as") {
                self.bump();
                let (alias, _) = self.expect_ident("import alias")?;
                imp = format!("{imp} as {alias}");
            }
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
            pure_modules: pure.then(|| name.clone()).into_iter().collect(),
            name,
            imports,
            items,
            public_symbols,
            private_symbols,
            visibility_violations: Vec::new(),
        })
    }

    /// Returns `(vis, item)` where `vis`: 0 = default, 1 = `pub`, 2 = `priv`.
    pub(super) fn parse_item_with_visibility(&mut self) -> Result<(u8, Item), ParseError> {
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

    pub(super) fn parse_item(&mut self) -> Result<Item, ParseError> {
        let mut tier = Tier::Shared;
        let mut memo = false;
        let mut fast_math = false;
        while let TokenKind::AtIdent(name) = self.peek().kind.clone() {
            let span = self.bump().span;
            match name.as_str() {
                "server" => tier = Tier::Server,
                "client" => tier = Tier::Client,
                "edge" => tier = Tier::Edge,
                "gpu" => tier = Tier::Gpu,
                "memo" => memo = true,
                "fast_math" => fast_math = true,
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
                Ok(Item::Fn(self.parse_fn(tier, reactive, memo, fast_math)?))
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

    pub(super) fn parse_fields(&mut self) -> Result<Vec<FieldDef>, ParseError> {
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

    pub(super) fn parse_type_alias(&mut self) -> Result<RefinementTypeDef, ParseError> {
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

    pub(super) fn parse_trait(&mut self) -> Result<TraitDef, ParseError> {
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

    pub(super) fn parse_impl(&mut self) -> Result<ImplDef, ParseError> {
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
                fast_math: false,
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

    pub(super) fn parse_struct(&mut self) -> Result<StructDef, ParseError> {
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

    pub(super) fn parse_table(
        &mut self,
        tier: Tier,
        durable: bool,
    ) -> Result<TableDef, ParseError> {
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

    pub(super) fn parse_typestate(&mut self, is_linear: bool) -> Result<TypestateDef, ParseError> {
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

    pub(super) fn parse_effect(&mut self) -> Result<EffectDef, ParseError> {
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

    pub(super) fn parse_test(&mut self) -> Result<TestDef, ParseError> {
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

    pub(super) fn parse_ident_brace_list(&mut self) -> Result<Vec<String>, ParseError> {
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

    pub(super) fn parse_clause_list(&mut self) -> Result<Vec<Expr>, ParseError> {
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

    /// Parses a `decreases` clause, if there is one. A function or loop has at most one.
    pub(super) fn parse_decreases_opt(
        &mut self,
        decreases: &mut Option<Expr>,
    ) -> Result<bool, ParseError> {
        if !matches!(&self.peek().kind, TokenKind::Ident(s) if s == "decreases") {
            return Ok(false);
        }
        let span = self.bump().span;
        if decreases.is_some() {
            return Err(ParseError {
                message: "a second `decreases`: a function or loop has only one measure".into(),
                span,
            });
        }
        if self.eat(&TokenKind::LBrace) {
            *decreases = Some(self.parse_expr()?);
            let _ = self.eat(&TokenKind::Comma);
            self.expect(&TokenKind::RBrace, "'}'")?;
        } else {
            *decreases = Some(self.parse_expr_no_struct_lit()?);
        }
        Ok(true)
    }

    pub(super) fn parse_extern_fn(&mut self) -> Result<ExternFnDef, ParseError> {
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

    pub(super) fn parse_fn(
        &mut self,
        tier: Tier,
        reactive: bool,
        memo: bool,
        fast_math: bool,
    ) -> Result<FnDef, ParseError> {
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
            } else if self.check(&TokenKind::Ensures) {
                let clause_span = self.bump().span;
                let bind = if self.eat(&TokenKind::Pipe) {
                    let (b, _) = self.expect_ident("ensures result binding")?;
                    self.expect(&TokenKind::Pipe, "'|'")?;
                    Some(b)
                } else {
                    None
                };
                let first = ensures_bind.get_or_insert_with(|| bind.clone());
                if *first != bind {
                    let name = |b: &Option<String>| match b {
                        Some(b) => format!("`ensures |{b}|`"),
                        None => "`ensures` without a name".into(),
                    };
                    return Err(ParseError {
                        message: format!(
                            "every `ensures` of a function must give the result the same name: found {} after {}",
                            name(&bind),
                            name(first)
                        ),
                        span: clause_span,
                    });
                }
                ensures.extend(self.parse_clause_list()?);
            } else if !self.parse_decreases_opt(&mut decreases)? {
                break;
            }
        }
        let ensures_bind = ensures_bind.flatten();

        let body = self.parse_block()?;
        Ok(FnDef {
            tier,
            reactive,
            memo,
            fast_math,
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
