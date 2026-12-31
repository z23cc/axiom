//! The text of a value: f-strings, `StrBuf.push_str(f"..")` and `Console.print`.

use super::*;

enum Piece<'a> {
    Lit(&'a str),
    Value(ValueId),
}

impl<'m, 'c> FullLowerCtx<'m, 'c> {
    /// Normalize a key before the backend sees a word without its table name.
    pub(super) fn printable(&mut self, val: ValueId, span: Span) -> Result<ValueId, String> {
        match self.val_ty(val) {
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Str => {
                Ok(val)
            }
            ty @ TypeExpr::Key(_) => {
                let prefix = SsaOp::ConstStr(format!("{}#", ty.display()));
                let prefix = self.emit_ty(TypeExpr::Str, prefix, span);
                let id = self.coerce(val, &TypeExpr::U64, span);
                let digits = self.emit_rt("axiom_u64_to_str", &[id], TypeExpr::Str, span);
                Ok(self.emit_rt("axiom_str_concat", &[prefix, digits], TypeExpr::Str, span))
            }
            ty => Err(format!(
                "[TYPE_MISMATCH] line {}: a value of type `{}` has no text; print its parts, which are numbers, `bool` or `str`",
                span.line,
                written(&ty)
            )),
        }
    }

    fn text_of(&mut self, val: ValueId, span: Span) -> Result<ValueId, String> {
        let val = self.printable(val, span)?;
        let (callee, arg) = match self.val_ty(val) {
            TypeExpr::Str => return Ok(val),
            TypeExpr::F64 => ("axiom_f64_to_str", val),
            TypeExpr::I64 => ("axiom_i64_to_str", val),
            TypeExpr::Bool => ("axiom_bool_to_str", self.coerce(val, &TypeExpr::U64, span)),
            _ => ("axiom_u64_to_str", val),
        };
        Ok(self.emit_rt(callee, &[arg], TypeExpr::Str, span))
    }

    fn format_pieces<'a>(
        &mut self,
        parts: &'a [FormatPart],
        env: &mut BTreeMap<String, VarSlot>,
        span: Span,
    ) -> Result<Vec<Piece<'a>>, String> {
        let mut pieces = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                FormatPart::Lit(s) if s.is_empty() => {}
                FormatPart::Lit(s) => pieces.push(Piece::Lit(s)),
                FormatPart::Expr(e) => {
                    let val = self.lower_expr(e, env)?;
                    let val = self.printable(val, span)?;
                    pieces.push(Piece::Value(val));
                }
            }
        }
        Ok(pieces)
    }

    pub(super) fn lower_format_str(
        &mut self,
        parts: &[FormatPart],
        env: &mut BTreeMap<String, VarSlot>,
        span: Span,
    ) -> Result<ValueId, String> {
        // Avoid copying each growing prefix. Evaluate the expressions before
        // allocating scratch so an early return cannot strand the buffer.
        if parts.len() >= 8 {
            let pieces = self.format_pieces(parts, env, span)?;
            let buf = self.emit_rt(
                "axiom_strbuf_new",
                &[],
                TypeExpr::Named("StrBuf".into()),
                span,
            );
            self.push_pieces(buf, &pieces, span)?;
            let text = self.emit_rt("axiom_strbuf_as_str", &[buf], TypeExpr::Str, span);
            self.emit_rt("axiom_strbuf_drop", &[buf], TypeExpr::Unit, span);
            return Ok(text);
        }
        let mut text: Option<ValueId> = None;
        for part in parts {
            let chunk = match part {
                FormatPart::Lit(s) => self.emit_ty(TypeExpr::Str, SsaOp::ConstStr(s.clone()), span),
                FormatPart::Expr(e) => {
                    let val = self.lower_expr(e, env)?;
                    self.text_of(val, span)?
                }
            };
            text = Some(match text {
                None => chunk,
                Some(before) => {
                    self.emit_rt("axiom_str_concat", &[before, chunk], TypeExpr::Str, span)
                }
            });
        }
        Ok(text
            .unwrap_or_else(|| self.emit_ty(TypeExpr::Str, SsaOp::ConstStr(String::new()), span)))
    }

    /// `sb.push_str(f"..")` without a string for the whole text.
    pub(super) fn lower_push_format_str(
        &mut self,
        buf_slot: &VarSlot,
        parts: &[FormatPart],
        env: &mut BTreeMap<String, VarSlot>,
        span: Span,
    ) -> Result<ValueId, String> {
        let pieces = self.format_pieces(parts, env, span)?;
        let buf = self.emit_load(buf_slot.ptr, &buf_slot.ty, span);
        // A `str` can be the text of the buffer itself, which the first append changes or moves.
        let reads_after_append = pieces
            .iter()
            .skip(1)
            .any(|piece| matches!(piece, Piece::Value(v) if self.val_ty(*v) == TypeExpr::Str));
        if !reads_after_append {
            self.push_pieces(buf, &pieces, span)?;
            return Ok(self.emit_unit(span));
        }
        let scratch = self.emit_rt("axiom_strbuf_new", &[], buf_slot.ty.clone(), span);
        self.push_pieces(scratch, &pieces, span)?;
        let text = self.emit_rt("axiom_strbuf_as_str", &[scratch], TypeExpr::Str, span);
        self.emit_rt("axiom_strbuf_push_str", &[buf, text], TypeExpr::Unit, span);
        self.emit_rt("axiom_strbuf_drop", &[scratch], TypeExpr::Unit, span);
        Ok(self.emit_unit(span))
    }

    fn push_pieces(&mut self, buf: ValueId, pieces: &[Piece], span: Span) -> Result<(), String> {
        for piece in pieces {
            let (callee, arg) = match piece {
                Piece::Lit(s) if s.len() == 1 => {
                    let byte = SsaOp::ConstInt(s.as_bytes()[0] as i128);
                    (
                        "axiom_strbuf_push_byte",
                        self.emit_ty(TypeExpr::U64, byte, span),
                    )
                }
                Piece::Lit(s) => (
                    "axiom_strbuf_push_str",
                    self.emit_ty(TypeExpr::Str, SsaOp::ConstStr(s.to_string()), span),
                ),
                Piece::Value(v) if self.val_ty(*v) == TypeExpr::U64 => {
                    ("axiom_strbuf_push_u64", *v)
                }
                Piece::Value(v) => ("axiom_strbuf_push_str", self.text_of(*v, span)?),
            };
            self.emit_rt(callee, &[buf, arg], TypeExpr::Unit, span);
        }
        Ok(())
    }
}
