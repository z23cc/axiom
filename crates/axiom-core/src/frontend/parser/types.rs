//! Type expression parsing (`u64`, `Key<T>`, `Secret<O, T>`, `Tainted<T>`, generics, unions).

use super::{ParseError, Parser, spellings};
use crate::ast::*;
use crate::lexer::TokenKind;

impl Parser {
    pub(super) fn parse_type(&mut self) -> Result<TypeExpr, ParseError> {
        self.nested(Self::parse_type_inner)
    }

    fn parse_type_inner(&mut self) -> Result<TypeExpr, ParseError> {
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

    /// The type after `->`, or unit if there is none.
    pub(super) fn parse_return_type(&mut self) -> Result<TypeExpr, ParseError> {
        let before = self.consumed_end();
        if !self.eat(&TokenKind::Arrow) {
            return Ok(TypeExpr::Unit);
        }
        let ty = self.parse_type()?;
        if ty == TypeExpr::Unit {
            let end = self.consumed_end();
            self.old(spellings::UNIT_RETURN, [(before..end, "")]);
        }
        Ok(ty)
    }

    pub(super) fn parse_signature_uses(&mut self) -> Result<Vec<String>, ParseError> {
        if self.eat(&TokenKind::Uses) {
            Ok(normalize_uses(self.parse_ident_brace_list()?))
        } else {
            Ok(Vec::new())
        }
    }

    pub(super) fn parse_param_type(&mut self) -> Result<TypeExpr, ParseError> {
        // Function type `fn(T1, T2) -> Ret` (zero-cost monomorphized higher-order params)
        if self.eat(&TokenKind::Fn) {
            self.expect(&TokenKind::LParen, "'('")?;
            let mut params = Vec::new();
            while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                params.push(self.parse_param_type()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen, "')'")?;
            let ret = self.parse_return_type()?;
            return Ok(TypeExpr::Fn {
                params,
                ret: Box::new(ret),
                uses: self.parse_signature_uses()?,
            });
        }
        self.parse_type()
    }

    pub(super) fn parse_single_type(&mut self) -> Result<TypeExpr, ParseError> {
        if self.eat(&TokenKind::LBracket) {
            let elem = self.parse_type()?;
            self.expect(&TokenKind::Semi, "';'")?;
            let n = self.array_len()?;
            return Ok(super::arrays::array_type(&elem, n));
        }
        if self.check(&TokenKind::Fn) {
            return Err(ParseError {
                message: "function types are only allowed as function or method parameter types"
                    .into(),
                span: self.peek().span,
            });
        }
        // Unit `()` or tuple types `(T0, T1)` .. `(T0, T1, T2, T3)`
        let open = self.peek().span;
        if self.eat(&TokenKind::LParen) {
            if self.eat(&TokenKind::RParen) {
                return Ok(TypeExpr::Unit);
            }
            let first = self.parse_type()?;
            if self.eat(&TokenKind::Comma) {
                let mut elems = vec![first];
                while !self.check(&TokenKind::RParen) && !self.check(&TokenKind::Eof) {
                    elems.push(self.parse_type()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                let rspan = self.expect(&TokenKind::RParen, "')'")?.span;
                if elems.len() < 2 || elems.len() > 4 {
                    return Err(ParseError {
                        message: format!(
                            "tuples support between 2 and 4 elements, found {}",
                            elems.len()
                        ),
                        span: rspan,
                    });
                }
                let joined = elems
                    .iter()
                    .map(|t| t.display())
                    .collect::<Vec<_>>()
                    .join(",");
                return Ok(TypeExpr::Named(format!("Tuple{}<{}>", elems.len(), joined)));
            }
            let close = self.expect(&TokenKind::RParen, "')'")?.span;
            if !matches!(first, TypeExpr::Union(_)) {
                let edits = [(open.start..open.end, ""), (close.start..close.end, "")];
                self.old(spellings::TYPE_PARENS, edits);
            }
            return Ok(first);
        }
        let name_span = self.peek().span;
        let name = self.parse_path("type name")?;
        match name.as_str() {
            "i64" => Ok(TypeExpr::I64),
            "u64" => Ok(TypeExpr::U64),
            "f64" => Ok(TypeExpr::F64),
            "bool" => Ok(TypeExpr::Bool),
            "str" => Ok(TypeExpr::Str),
            "unit" => Ok(TypeExpr::Unit),
            "Key" => {
                self.expect(&TokenKind::Lt, "'<'")?;
                let tbl = self.parse_path("table name")?;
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
                if !self.eat(&TokenKind::Lt) {
                    return Err(ParseError {
                        message: "Vec requires an element type: write Vec<u64> for a vector of u64"
                            .into(),
                        span: name_span,
                    });
                }
                let inner = self.parse_type()?;
                self.expect_gt()?;
                if inner == TypeExpr::U64 {
                    Ok(TypeExpr::Named("Vec".into()))
                } else {
                    Ok(TypeExpr::Named(format!("Vec<{}>", inner.display())))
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
                    let end = name_span.end;
                    self.old(spellings::MAP_TYPE, [(end..end, "<u64, u64>")]);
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
                let less = self.peek().span;
                if self.eat(&TokenKind::Lt) {
                    let mut args = Vec::new();
                    loop {
                        args.push(self.parse_type()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.expect_gt()?;
                    if (2..=4).contains(&args.len()) && name == format!("Tuple{}", args.len()) {
                        let end = self.consumed_end();
                        let edits = [(name_span.start..less.end, "("), (end - 1..end, ")")];
                        self.old(spellings::TUPLE_TYPE, edits);
                    }
                    Ok(generic_type(name, &args))
                } else {
                    Ok(TypeExpr::Named(name))
                }
            }
        }
    }
}

/// The type `name<args>`. Every such type of the parser comes from here: a type has to be the same
/// when its printed text is parsed again.
pub(super) fn generic_type(name: String, args: &[TypeExpr]) -> TypeExpr {
    if let [TypeExpr::Named(single)] = args
        && !single.contains('<')
        && !single.contains("::")
    {
        return TypeExpr::Typestate(name, single.clone());
    }
    let args: Vec<_> = args.iter().map(TypeExpr::display).collect();
    TypeExpr::Named(format!("{name}<{}>", args.join(",")))
}
