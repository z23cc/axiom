//! Top-level module and item parsing (`struct`, `table`, `enum`/`typestate`, `trait`, `impl`, `fn`, `extern fn`, `effect`, `test`).

use super::{DistinctNames, ParseError, Parser, spellings};
use crate::ast::*;
use crate::lexer::TokenKind;

/// What stands before an item: a slot that can be filled once, the text, and its place.
#[derive(Default)]
struct Modifiers(Vec<(&'static str, String, Span)>);

impl Modifiers {
    fn add(&mut self, slot: &'static str, name: String, span: Span) -> Result<(), ParseError> {
        if let Some((_, first, _)) = self.0.iter().find(|(s, ..)| *s == slot) {
            return Err(ParseError {
                message: format!("{name} after {first}: an item has only one {slot}"),
                span,
            });
        }
        self.0.push((slot, name, span));
        Ok(())
    }

    fn has(&self, slot: &str) -> bool {
        self.0.iter().any(|(s, ..)| *s == slot)
    }

    /// Refuses what has no meaning for this kind of item.
    fn only(&self, kind: &str, supported: &[&str]) -> Result<(), ParseError> {
        match self.0.iter().find(|(s, ..)| !supported.contains(s)) {
            Some((_, name, span)) => Err(ParseError {
                message: format!("{kind} cannot be {name}"),
                span: *span,
            }),
            None => Ok(()),
        }
    }
}

impl Parser {
    /// A method receiver always inherits its type from the enclosing trait or impl.
    fn parse_params(
        &mut self,
        modes: bool,
        self_ty: Option<&TypeExpr>,
    ) -> Result<Vec<Param>, ParseError> {
        self.expect(&TokenKind::LParen, "'('")?;
        let mut params = Vec::new();
        let mut names = DistinctNames::new("parameter");
        while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
            let span = self.peek().span;
            let mode = if modes && self.eat(&TokenKind::Mut) {
                ParamMode::Mut
            } else if modes && self.eat(&TokenKind::Take) {
                ParamMode::Take
            } else {
                ParamMode::Read
            };
            let (name, name_span) = self.expect_binding("parameter name")?;
            names.add(&name, name_span)?;
            let ty = match self_ty {
                Some(ty) if name == "self" => {
                    if self.check(&TokenKind::Colon) {
                        return Err(ParseError {
                            message: "method receiver `self` cannot have an explicit type".into(),
                            span: self.peek().span,
                        });
                    }
                    ty.clone()
                }
                _ => {
                    self.expect(&TokenKind::Colon, "':'")?;
                    self.parse_param_type()?
                }
            };
            params.push(Param {
                mode,
                name,
                ty,
                span,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "')'")?;
        Ok(params)
    }

    pub(super) fn parse_module(
        &mut self,
        mut ranges: Option<&mut Vec<std::ops::Range<usize>>>,
    ) -> Result<Module, ParseError> {
        let pure = matches!(&self.peek().kind, TokenKind::Ident(word) if word == "pure");
        if pure {
            self.bump();
        }
        let name = if pure || self.check(&TokenKind::Module) {
            let keyword = self.expect(&TokenKind::Module, "module")?;
            if self.peek().span.line != keyword.span.line {
                return Err(ParseError {
                    message: "expected module name on the same line as `module`".into(),
                    span: self.peek().span,
                });
            }
            let (n, _) = self.expect_ident("module name")?;
            let end = self.consumed_end();
            if self.eat(&TokenKind::Semi) {
                let semi = self.consumed_end();
                self.old(spellings::MODULE_SEMICOLON, [(end..semi, "")]);
            }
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
            if self.eat_contextual("as") {
                let (alias, _) = self.expect_ident("import alias")?;
                imp = format!("{imp} as {alias}");
            }
            let end = self.consumed_end();
            if !self.eat(&TokenKind::Semi) {
                self.old(spellings::IMPORT_SEMICOLON, [(end..end, ";")]);
            }
            imports.push(imp);
        }

        let mut items = Vec::new();
        let mut public_symbols = std::collections::BTreeSet::new();
        let mut private_symbols = std::collections::BTreeSet::new();
        while !self.check(&TokenKind::Eof) {
            let start = self.peek().span.start;
            let (vis, mut item) = self.parse_item_with_visibility()?;
            if let Some(ranges) = &mut ranges {
                ranges.push(start..self.tokens[self.pos - 1].span.end);
            }
            let is_priv = vis != 1;
            if let Some(sym) = item_top_symbol_name(&item) {
                if is_priv {
                    private_symbols.insert(sym);
                } else {
                    public_symbols.insert(sym);
                }
            }
            let mod_origin = Some(name.clone());
            match &mut item {
                Item::Struct(s) => s.origin_module = mod_origin,
                Item::TypeAlias(t) => t.origin_module = mod_origin,
                Item::Test(t) => t.origin_module = mod_origin,
                Item::Fn(f) => {
                    f.is_priv = is_priv;
                    f.origin_module = mod_origin;
                }
                Item::ExternFn(ef) => {
                    ef.is_priv = is_priv;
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

    /// What stands before a declaration: 0 = nothing, 1 = `pub`, 2 = `priv`.
    fn visibility(&self) -> u8 {
        match &self.peek().kind {
            TokenKind::Ident(kw) if kw == "pub" => 1,
            TokenKind::Ident(kw) if kw == "priv" => 2,
            _ => 0,
        }
    }

    /// Reads what stands before a field or a method, and says whether that makes it private. One
    /// that `follows` is as visible as what it belongs to.
    fn parse_member_visibility(&mut self, follows: bool) -> bool {
        let vis = self.visibility();
        if vis != 0 {
            self.bump_visibility(vis);
        }
        vis != 1 && !follows
    }

    fn bump_visibility(&mut self, vis: u8) -> Span {
        let span = self.bump().span;
        if vis == 2 {
            let word = span.start..self.peek().span.start;
            self.old(spellings::PRIV, [(word, "")]);
        }
        span
    }

    /// Returns `(vis, item)` with the `visibility` of the item.
    pub(super) fn parse_item_with_visibility(&mut self) -> Result<(u8, Item), ParseError> {
        let repr = if self.eat(&TokenKind::Hash) {
            Some(self.parse_repr()?)
        } else {
            None
        };
        let mut modifiers = Modifiers::default();
        let vis = self.visibility();
        if vis != 0 {
            let name = if vis == 1 { "`pub`" } else { "`priv`" };
            modifiers.add("visibility", name.into(), self.bump_visibility(vis))?;
        }
        if repr.is_some() && !self.check(&TokenKind::Struct) {
            return Err(ParseError {
                span: self.peek().span,
                message: "repr requires a struct and may appear only once".into(),
            });
        }
        let mut item = self.parse_item(modifiers)?;
        if let (Some(repr), Item::Struct(s)) = (repr, &mut item) {
            s.repr = repr;
        }
        Ok((vis, item))
    }

    fn parse_repr(&mut self) -> Result<StructRepr, ParseError> {
        self.expect(&TokenKind::LBracket, "'[' in #[repr(...)]")?;
        if !self.eat_contextual("repr") {
            return Err(ParseError {
                span: self.peek().span,
                message: "expected repr attribute".into(),
            });
        }
        self.expect(&TokenKind::LParen, "'(' after repr")?;
        let repr = if self.eat_contextual("packed") {
            StructRepr::Packed
        } else if self.eat_contextual("C") {
            let align = if self.eat(&TokenKind::Comma) {
                if !self.eat_contextual("align") {
                    return Err(ParseError {
                        span: self.peek().span,
                        message: "expected align(N) in repr(C, align(N))".into(),
                    });
                }
                self.expect(&TokenKind::LParen, "'(' in repr align")?;
                let n = match self.peek().kind {
                    TokenKind::Int(n)
                        if (1..=4096).contains(&n) && (n as usize).is_power_of_two() =>
                    {
                        n as usize
                    }
                    _ => {
                        return Err(ParseError {
                            span: self.peek().span,
                            message: "repr alignment must be a power of two from 1 through 4096"
                                .into(),
                        });
                    }
                };
                self.bump();
                self.expect(&TokenKind::RParen, "')' in repr align")?;
                Some(n)
            } else {
                None
            };
            StructRepr::C { align }
        } else {
            return Err(ParseError {
                span: self.peek().span,
                message: "expected repr(C), repr(packed) or repr(C, align(N))".into(),
            });
        };
        self.expect(&TokenKind::RParen, "')' after repr arguments")?;
        self.expect(&TokenKind::RBracket, "']' after repr")?;
        Ok(repr)
    }

    fn parse_item(&mut self, mut modifiers: Modifiers) -> Result<Item, ParseError> {
        let mut tier = Tier::Shared;
        loop {
            let token = self.peek().clone();
            let (slot, name) = match &token.kind {
                TokenKind::AtIdent(name) => {
                    let slot = match name.as_str() {
                        "memo" => "memo",
                        "fast_math" => "fast_math",
                        _ => "tier",
                    };
                    (slot, format!("`@{name}`"))
                }
                TokenKind::Durable => ("durable", "`durable`".into()),
                TokenKind::Reactive => ("reactive", "`reactive`".into()),
                _ => break,
            };
            modifiers.add(slot, name, token.span)?;
            if slot == "tier" {
                tier = self.parse_tier_opt()?;
            } else {
                self.bump();
            }
        }

        let keyword = match &self.peek().kind {
            TokenKind::Ident(kw) => kw.clone(),
            _ => String::new(),
        };
        let (kind, supported): (&str, &[&str]) = match self.peek().kind {
            TokenKind::Struct => ("a struct", &["visibility"]),
            TokenKind::Table => ("a table", &["visibility", "tier", "durable"]),
            TokenKind::Typestate => ("a typestate", &["visibility"]),
            TokenKind::Enum => ("an enum", &["visibility"]),
            TokenKind::Effect => ("an effect", &["visibility"]),
            TokenKind::Test => ("a test", &[]),
            TokenKind::Extern => ("an extern fn", &["visibility"]),
            TokenKind::Fn => (
                "a function",
                &["visibility", "tier", "memo", "fast_math", "reactive"],
            ),
            _ => match keyword.as_str() {
                "type" => ("a type", &["visibility"]),
                "trait" => ("a trait", &["visibility"]),
                "impl" => ("an impl", &[]),
                _ => ("", &[]),
            },
        };
        if !kind.is_empty() {
            modifiers.only(kind, supported)?;
        }

        match self.peek().kind {
            TokenKind::Struct => Ok(Item::Struct(self.parse_struct()?)),
            TokenKind::Table => {
                let durable = modifiers.has("durable");
                Ok(Item::Table(self.parse_table(tier, durable)?))
            }
            TokenKind::Typestate => Ok(Item::Typestate(self.parse_typestate(true)?)),
            TokenKind::Enum => Ok(Item::Typestate(self.parse_typestate(false)?)),
            TokenKind::Effect => Ok(Item::Effect(self.parse_effect()?)),
            TokenKind::Test => Ok(Item::Test(self.parse_test()?)),
            TokenKind::Extern => Ok(Item::ExternFn(self.parse_extern_fn()?)),
            TokenKind::Fn => {
                let mut f = self.parse_fn()?;
                f.tier = tier;
                f.reactive = modifiers.has("reactive");
                f.memo = modifiers.has("memo");
                f.fast_math = modifiers.has("fast_math");
                Ok(Item::Fn(f))
            }
            _ if keyword == "type" => Ok(Item::TypeAlias(self.parse_type_alias()?)),
            _ if keyword == "trait" => Ok(Item::Trait(self.parse_trait()?)),
            _ if keyword == "impl" => Ok(Item::Impl(self.parse_impl()?)),
            _ => Err(ParseError {
                message: format!(
                    "expected top-level item (struct, table, typestate, fn), found {:?}",
                    self.peek().kind
                ),
                span: self.peek().span,
            }),
        }
    }

    /// The fields of a struct, or with `follow` those that are as visible as what they are in.
    pub(super) fn parse_fields(&mut self, follow: bool) -> Result<Vec<FieldDef>, ParseError> {
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut fields = Vec::new();
        let mut names = DistinctNames::new("field");
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let is_priv = self.parse_member_visibility(follow);
            let (name, span) = self.expect_ident("field name")?;
            names.add(&name, span)?;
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
        self.next_made_up = self.first_made_up;
        let start = self.bump().span; // contextual `type`
        let (name, _) = self.expect_type_binding("refinement type name")?;
        self.expect(&TokenKind::Eq, "'='")?;
        let base_ty = self.parse_type()?;
        let predicate = if matches!(&self.peek().kind, TokenKind::Ident(w) if w == "where") {
            self.bump();
            self.parse_expr()?
        } else {
            Expr::BoolLit(true, start)
        };
        self.expect(&TokenKind::Semi, "';' after type alias")?;
        Ok(RefinementTypeDef {
            name,
            base_ty,
            predicate,
            origin_module: None,
            span: start,
        })
    }

    pub(super) fn parse_trait(&mut self) -> Result<TraitDef, ParseError> {
        let span = self.bump().span; // contextual `trait`
        let (name, _) = self.expect_type_binding("trait name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut methods = Vec::new();
        let mut names = DistinctNames::new("method");
        let self_ty = TypeExpr::Named("Self".into());
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let vis = self.visibility();
            if vis == 2 {
                self.bump_visibility(vis);
            }
            let mspan = self.expect(&TokenKind::Fn, "'fn'")?.span;
            let (mname, name_span) = self.expect_ident("trait method name")?;
            names.add(&mname, name_span)?;
            let params = self.parse_params(true, Some(&self_ty))?;
            let ret_ty = self.parse_return_type()?;
            let uses = self.parse_signature_uses()?;
            self.expect(&TokenKind::Semi, "';' after trait method signature")?;
            methods.push(TraitMethodSig {
                uses,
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

    fn check_type_params(&self) -> Result<(), ParseError> {
        if self.check(&TokenKind::Lt) && self.peek_n(1).kind == TokenKind::Gt {
            return Err(ParseError {
                message: "expected type parameter inside `<>`".into(),
                span: self.peek_n(1).span,
            });
        }
        Ok(())
    }

    pub(super) fn parse_impl(&mut self) -> Result<ImplDef, ParseError> {
        let span = self.bump().span; // contextual `impl`
        self.check_type_params()?;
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
        let self_ty = TypeExpr::Named(target_ty.clone());
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let is_priv = self.parse_member_visibility(!trait_name.is_empty());
            let mspan = self.expect(&TokenKind::Fn, "'fn'")?.span;
            let (mname, _) = self.expect_ident("impl method name")?;
            let mut effect_params = Vec::new();
            if trait_name.is_empty() && self.check(&TokenKind::Lt) {
                self.check_type_params()?;
                self.expect(&TokenKind::Lt, "'<'")?;
                let mut ep_names = DistinctNames::new("effect parameter");
                while !self.check(&TokenKind::Gt)
                    && !self.check(&TokenKind::Shr)
                    && !self.check(&TokenKind::Eof)
                {
                    self.expect(&TokenKind::Effect, "'effect'")?;
                    let (ep, ep_span) = self.expect_type_binding("effect parameter")?;
                    ep_names.add(&ep, ep_span)?;
                    effect_params.push(ep);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect_gt()?;
            }
            let params = self.parse_params(true, Some(&self_ty))?;
            let ret_ty = self.parse_return_type()?;
            let uses = if self.eat(&TokenKind::Uses) {
                self.parse_ident_brace_list()?
            } else {
                Vec::new()
            };
            let body = self.parse_block()?;
            self.body_spellings(&body);
            methods.push(FnDef {
                tier: Tier::Shared,
                reactive: false,
                memo: false,
                fast_math: false,
                is_drop_glue: false,
                is_priv,
                origin_module: None,
                name: mname,
                type_params: Vec::new(),
                type_bounds: Vec::new(),
                effect_params,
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
        let (name, _) = self.expect_type_binding("struct name")?;
        self.check_type_params()?;
        let type_params = self.parse_type_params_opt()?;
        let fields = self.parse_fields(false)?;
        Ok(StructDef {
            repr: StructRepr::Native,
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
        let (name, _) = self.expect_type_binding("table name")?;
        let fields = self.parse_fields(true)?;
        Ok(TableDef {
            tier,
            durable,
            declared: name.clone(),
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
        let (name, _) = self.expect_type_binding(if is_linear {
            "typestate name"
        } else {
            "enum name"
        })?;
        self.check_type_params()?;
        let type_params = self.parse_type_params_opt()?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut variants = Vec::new();
        let mut names = DistinctNames::new("variant");
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let (vname, vspan) = self.expect_ident("state variant name")?;
            self.check_type_name(&vname, vspan, "variant name")?;
            names.add(&vname, vspan)?;
            let fields = if self.check(&TokenKind::LBrace) {
                self.parse_fields(true)?
            } else {
                Vec::new()
            };
            variants.push(StateVariant {
                name: vname,
                fields,
                span: vspan,
            });
            self.comma_between("variants")?;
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
        let (name, _) = self.expect_binding("effect name")?;
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut ops = Vec::new();
        let mut names = DistinctNames::new("operation");
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            let vis = self.visibility();
            if vis == 2 {
                self.bump_visibility(vis);
            }
            let ospan = self.expect(&TokenKind::Fn, "'fn'")?.span;
            let (oname, name_span) = self.expect_ident("effect op name")?;
            names.add(&oname, name_span)?;
            let params = self.parse_params(false, None)?;
            let ret_ty = self.parse_return_type()?;
            self.expect(&TokenKind::Semi, "';' after effect operation signature")?;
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
        self.next_made_up = self.first_made_up;
        let span = self.expect(&TokenKind::Test, "'test'")?.span;
        let name = match self.peek().kind.clone() {
            TokenKind::Str(s) => {
                self.bump();
                s
            }
            TokenKind::Ident(s) => {
                let Span { start, end, .. } = self.bump().span;
                let edits = [(start..start, "\""), (end..end, "\"")];
                self.old(spellings::TEST_NAME, edits);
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
        Ok(TestDef {
            name,
            origin_module: None,
            body,
            span,
        })
    }

    pub(super) fn parse_ident_brace_list(&mut self) -> Result<Vec<String>, ParseError> {
        self.expect(&TokenKind::LBrace, "'{'")?;
        let mut items = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            items.push(self.parse_path("identifier")?);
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
        self.expect(&TokenKind::LBrace, "'{' before the decreases measure")?;
        *decreases = Some(self.parse_expr()?);
        self.expect(&TokenKind::RBrace, "'}' after a single decreases measure")?;
        Ok(true)
    }

    pub(super) fn parse_extern_fn(&mut self) -> Result<ExternFnDef, ParseError> {
        let span = self.expect(&TokenKind::Extern, "'extern'")?.span;
        self.expect(&TokenKind::Fn, "'fn'")?;
        let (name, _) = self.expect_binding("extern function name")?;
        let params = self.parse_params(false, None)?;
        let ret_ty = self.parse_return_type()?;
        let uses = if self.eat(&TokenKind::Uses) {
            Some(self.parse_ident_brace_list()?)
        } else {
            None
        };
        let link_name = if self.eat(&TokenKind::Eq) {
            self.expect_ident("C symbol")?.0
        } else {
            name.clone()
        };
        self.expect(&TokenKind::Semi, "';' after extern function signature")?;
        Ok(ExternFnDef {
            link_name,
            name,
            params,
            ret_ty,
            uses,
            trusted_stdlib: false,
            is_priv: false,
            origin_module: None,
            c_signature: None,
            span,
        })
    }

    fn parse_fn(&mut self) -> Result<FnDef, ParseError> {
        self.next_made_up = self.first_made_up;
        let span = self.expect(&TokenKind::Fn, "'fn'")?.span;
        let (name, _) = self.expect_binding("function name")?;
        let mut names = DistinctNames::new("type parameter");
        let mut ep_names = DistinctNames::new("effect parameter");
        let mut type_params = Vec::new();
        let mut type_bounds = Vec::new();
        let mut effect_params = Vec::new();
        self.check_type_params()?;
        if self.eat(&TokenKind::Lt) {
            while !self.check(&TokenKind::Gt)
                && !self.check(&TokenKind::Shr)
                && !self.check(&TokenKind::Eof)
            {
                if self.eat(&TokenKind::Effect) {
                    let (ep, name_span) = self.expect_type_binding("effect parameter")?;
                    ep_names.add(&ep, name_span)?;
                    names.add(&ep, name_span)?;
                    effect_params.push(ep);
                } else {
                    let (tp, name_span) = self.expect_type_binding("type parameter")?;
                    names.add(&tp, name_span)?;
                    if self.eat(&TokenKind::Colon) {
                        loop {
                            type_bounds.push((tp.clone(), self.parse_path("trait bound name")?));
                            if !self.eat(&TokenKind::Plus) {
                                break;
                            }
                        }
                    }
                    type_params.push(tp);
                }
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect_gt()?;
        }
        let params = self.parse_params(true, None)?;

        let ret_ty = self.parse_return_type()?;

        let mut uses = Vec::new();
        let mut fails = Vec::new();
        let mut requires = Vec::new();
        let mut ensures_bind = None;
        let mut ensures = Vec::new();

        let mut decreases = None;
        let mut clauses = Vec::new();

        loop {
            let first = self.pos;
            if self.eat(&TokenKind::Uses) {
                uses.extend(self.parse_ident_brace_list()?);
            } else if self.eat(&TokenKind::Fails) {
                fails.extend(self.parse_ident_brace_list()?);
            } else if self.eat(&TokenKind::Requires) {
                requires.extend(self.parse_clause_list()?);
            } else if self.check(&TokenKind::Ensures) {
                let clause_span = self.bump().span;
                let bind = if self.eat(&TokenKind::Pipe) {
                    let (b, _) = self.expect_binding("ensures result binding")?;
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
            self.repeated_clause(&mut clauses, first);
        }
        let ensures_bind = ensures_bind.flatten();

        let body = self.parse_block()?;
        self.body_spellings(&body);
        Ok(FnDef {
            tier: Tier::Shared,
            reactive: false,
            memo: false,
            fast_math: false,
            is_drop_glue: false,
            is_priv: false,
            origin_module: None,
            name,
            type_params,
            type_bounds,
            effect_params,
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
