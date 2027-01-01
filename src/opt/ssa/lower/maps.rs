//! Methods of a map. An entry holds one word; a struct or an enum goes in a packet of its entry.

use super::*;
use crate::verify::expr_ty::map_elem_vec_ty;

impl FullLowerCtx<'_, '_> {
    pub(super) fn lower_map_method(
        &mut self,
        h: ValueId,
        (key_ty, val_ty): (TypeExpr, TypeExpr),
        method: &str,
        args: &[ValueId],
        span: Span,
    ) -> Result<ValueId, String> {
        let with_str_key = key_ty == TypeExpr::Str;
        let prefix = if with_str_key {
            "axiom_smap_"
        } else {
            "axiom_map_"
        };
        let symbol = |name: &str| format!("{prefix}{name}");
        let packet_words = self.packet_words(&val_ty);
        let has = |ctx: &mut Self, name: &str| {
            let args = [h, args[0]];
            if with_str_key {
                ctx.emit_rt_bool_i64(&symbol(name), &args, span)
            } else {
                ctx.emit_rt_bool_i8(&symbol(name), &args, span)
            }
        };
        Ok(match method {
            "set" => {
                let val = args[1];
                let given = self.val_ty(val);
                if self.packet_words(&given).is_some() != packet_words.is_some() {
                    return Err(format!(
                        "ssa lower: line {}: a value of type `{}` cannot go in a map of `{}`",
                        span.line,
                        written(&given),
                        written(&val_ty)
                    ));
                }
                let Some(words) = packet_words else {
                    let word = self.emit_ty(TypeExpr::U64, SsaOp::BoxI64(val), span);
                    let args = [h, args[0], word];
                    return Ok(self.emit_rt(&symbol("set"), &args, TypeExpr::Unit, span));
                };
                let words = self.int(words as i128, span);
                let ty = TypeExpr::Named(CTX.into());
                let packet = self.emit_rt(&symbol("packet"), &[h, args[0], words], ty, span);
                self.emit_store(packet, val, span);
                self.emit_unit(span)
            }
            "get" => {
                let word = self.emit_rt(&symbol("get"), &[h, args[0]], TypeExpr::U64, span);
                // A number, a key, a `bool` and a `str` have a value for a key that is not there.
                let there = match unwrap_ty(&val_ty) {
                    TypeExpr::Union(_) => Some(has(self, "has")),
                    // The word is an address.
                    TypeExpr::Named(_) | TypeExpr::Typestate(..) => {
                        Some(self.emit_ty(TypeExpr::Bool, SsaOp::IntToBool(word), span))
                    }
                    _ => None,
                };
                if let Some(cond) = there {
                    let fault = Fault::Index;
                    self.emit_ty(TypeExpr::Unit, SsaOp::Assert { cond, fault }, span);
                }
                self.map_value(word, &val_ty, span)
            }
            "get_or" => {
                // The runtime already gives 0 for a key that is not there.
                let mut insts = self.blocks[self.cur_bb].insts.iter();
                if packet_words.is_none()
                    && insts.any(|i| i.id == args[1] && matches!(i.op, SsaOp::ConstInt(0)))
                {
                    let word = self.emit_rt(&symbol("get"), &[h, args[0]], TypeExpr::U64, span);
                    return Ok(self.map_value(word, &val_ty, span));
                }
                let found = has(self, "has");
                let default = self.coerce(args[1], &val_ty, span);
                if packet_words.is_none() {
                    let word = self.emit_rt(&symbol("get"), &[h, args[0]], TypeExpr::U64, span);
                    let select = SsaOp::Select {
                        cond: found,
                        then_val: self.map_value(word, &val_ty, span),
                        else_val: default,
                    };
                    return Ok(self.emit_ty(val_ty, select, span));
                }
                let result = self.emit_alloca(&val_ty, span);
                self.emit_store(result, default, span);
                let then_bb = self.new_block("map_found");
                let end_bb = self.new_block("map_end");
                let branch = Terminator::Branch {
                    cond: found,
                    then_bb,
                    else_bb: end_bb,
                };
                self.set_term(self.cur_bb, branch);
                self.cur_bb = then_bb;
                let word = self.emit_rt(&symbol("get"), &[h, args[0]], TypeExpr::U64, span);
                let val = self.map_value(word, &val_ty, span);
                self.emit_store(result, val, span);
                self.set_term(then_bb, Terminator::Jump(end_bb));
                self.cur_bb = end_bb;
                self.emit_load(result, &val_ty, span)
            }
            "has" | "remove" => has(self, method),
            "clear" => self.emit_rt(&symbol("clear"), &[h], TypeExpr::Unit, span),
            "len" => self.emit_rt(&symbol("len"), &[h], TypeExpr::U64, span),
            "reserve" => {
                let cap = self.coerce(args[0], &TypeExpr::U64, span);
                self.emit_rt(&symbol("reserve"), &[h, cap], TypeExpr::Unit, span)
            }
            "keys" => self.emit_rt(&symbol("keys"), &[h], map_elem_vec_ty(&key_ty), span),
            "values" if packet_words.is_some() => {
                return Err(format!(
                    "ssa lower: line {}: a compiled program has no vector of `{}`; read the values with `get`",
                    span.line,
                    written(&val_ty)
                ));
            }
            "values" => self.emit_rt(&symbol("values"), &[h], map_elem_vec_ty(&val_ty), span),
            _ => return Err(format!("ssa lower: unknown Map method '{method}'")),
        })
    }

    /// The value of the word that an entry holds.
    fn map_value(&mut self, word: ValueId, val_ty: &TypeExpr, span: Span) -> ValueId {
        let is_packet = self.packet_words(val_ty).is_some();
        let to_ty = if is_packet {
            TypeExpr::Named(CTX.into())
        } else {
            val_ty.clone()
        };
        let unbox = SsaOp::UnboxI64 {
            val: word,
            to_ty: to_ty.clone(),
        };
        let val = self.emit_ty(to_ty, unbox, span);
        if is_packet {
            self.emit_load(val, val_ty, span)
        } else {
            val
        }
    }
}
