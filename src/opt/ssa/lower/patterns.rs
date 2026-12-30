//! The tests and the names of a pattern.

use super::*;

type Env = BTreeMap<String, VarSlot>;

impl FullLowerCtx<'_, '_> {
    /// Goes on in the current block if `val` matches `pattern`, and to `fail_bb` if not. The names of
    /// the pattern go into `env`.
    pub(super) fn lower_pattern(
        &mut self,
        pattern: &Pattern,
        val: ValueId,
        fail_bb: BlockId,
        env: &mut Env,
        span: Span,
    ) -> Result<(), String> {
        let ty = self.val_ty(val);
        if let (TypeExpr::Union(_), false) = (&ty, matches_all(pattern)) {
            return Err(format!(
                "ssa lower: line {}: a compiled program does not know which type a value of `{}` has, so `match` cannot ask for it; use an enum with a variant for each",
                span.line,
                ty.display()
            ));
        }
        match pattern {
            Pattern::Wildcard => {}
            Pattern::Bind(name) => self.bind(name, val, ty, env, span),
            Pattern::Int(n) => {
                let val = self.number(val, span);
                self.require(BinOp::Eq, val, *n, fail_bb, span);
            }
            Pattern::Range {
                start,
                end,
                inclusive,
            } => {
                let val = self.number(val, span);
                self.require(BinOp::Ge, val, *start, fail_bb, span);
                let below = if *inclusive { BinOp::Le } else { BinOp::Lt };
                self.require(below, val, *end, fail_bb, span);
            }
            Pattern::Bool(b) => {
                let val = self.number(val, span);
                self.require(BinOp::Eq, val, i128::from(*b), fail_bb, span);
            }
            Pattern::Str(text) => {
                let text = self.emit_ty(TypeExpr::Str, SsaOp::ConstStr(text.clone()), span);
                let same = self.emit_rt_bool_i64("axiom_str_eq", &[val, text], span);
                self.go_on_if(same, fail_bb);
            }
            Pattern::Tuple(parts) => {
                let TypeExpr::Named(name) = &ty else {
                    return Err(format!(
                        "ssa lower: tuple pattern on non-struct type {}",
                        ty.display()
                    ));
                };
                let def = *self
                    .module
                    .structs
                    .get(name.as_str())
                    .ok_or_else(|| format!("ssa lower: unknown tuple struct {name}"))?;
                for (nth, part) in parts.iter().enumerate() {
                    let field = format!("_{nth}");
                    let field_idx = (def.fields.iter())
                        .position(|f| f.name == field)
                        .ok_or_else(|| format!("ssa lower: missing field {field} on {name}"))?;
                    let get = SsaOp::FieldGet {
                        base: val,
                        struct_name: name.clone(),
                        field_idx,
                    };
                    let val = self.emit_ty(unwrap_ty(&def.fields[field_idx].ty), get, span);
                    self.lower_pattern(part, val, fail_bb, env, span)?;
                }
            }
            Pattern::Or(parts) => self.lower_alternatives(parts, val, fail_bb, env, span)?,
            Pattern::Variant {
                typestate,
                variant,
                bind,
            } => {
                let nth = (self.module.typestates.get(typestate.as_str()))
                    .ok_or_else(|| format!("ssa lower: unknown enum {typestate}"))?
                    .variants
                    .iter()
                    .position(|v| &v.name == variant)
                    .ok_or_else(|| format!("ssa lower: unknown variant {typestate}.{variant}"))?;
                let tag = SsaOp::VariantTag {
                    base: val,
                    typestate: typestate.clone(),
                };
                let tag = self.emit_ty(TypeExpr::U64, tag, span);
                self.require(BinOp::Eq, tag, nth as i128, fail_bb, span);
                if let Some(name) = bind {
                    let ty = TypeExpr::Typestate(typestate.clone(), variant.clone());
                    self.bind(name, val, ty, env, span);
                }
            }
        }
        Ok(())
    }

    /// Every alternative gives its own values to the same names.
    fn lower_alternatives(
        &mut self,
        parts: &[Pattern],
        val: ValueId,
        fail_bb: BlockId,
        env: &mut Env,
        span: Span,
    ) -> Result<(), String> {
        let before = self.cur_bb;
        let first_bb = self.new_block("pat_or_first");
        let ok_bb = self.new_block("pat_or_ok");
        self.cur_bb = first_bb;
        let mut shared = Env::new();
        for (nth, part) in parts.iter().enumerate() {
            let is_last = nth + 1 == parts.len();
            let next_bb = if is_last {
                fail_bb
            } else {
                self.new_block("pat_or_next")
            };
            let mut found = Env::new();
            self.lower_pattern(part, val, next_bb, &mut found, span)?;
            let end_bb = self.cur_bb;
            if nth == 0 {
                self.cur_bb = before;
                for (name, slot) in &found {
                    let ptr = self.emit_alloca(&slot.ty, span);
                    let ty = slot.ty.clone();
                    shared.insert(name.clone(), VarSlot { ptr, ty });
                }
                self.cur_bb = end_bb;
            }
            if !found.keys().eq(shared.keys()) {
                return Err(format!(
                    "ssa lower: line {}: every alternative of a pattern with `|` has to bind the same names",
                    span.line
                ));
            }
            for (slot, to) in found.values().zip(shared.values()) {
                let val = self.emit_load(slot.ptr, &slot.ty, span);
                let val = self.coerce(val, &to.ty, span);
                self.emit_store(to.ptr, val, span);
            }
            self.set_term(end_bb, Terminator::Jump(ok_bb));
            self.cur_bb = next_bb;
        }
        self.set_term(before, Terminator::Jump(first_bb));
        self.cur_bb = ok_bb;
        env.extend(shared);
        Ok(())
    }

    fn bind(&mut self, name: &str, val: ValueId, ty: TypeExpr, env: &mut Env, span: Span) {
        let ptr = self.emit_alloca(&ty, span);
        self.emit_store(ptr, val, span);
        env.insert(name.to_string(), VarSlot { ptr, ty });
    }

    /// `val` as the word that a number in a pattern compares with.
    fn number(&mut self, val: ValueId, span: Span) -> ValueId {
        match self.val_ty(val) {
            TypeExpr::I64 => val,
            _ => self.coerce(val, &TypeExpr::U64, span),
        }
    }

    fn require(&mut self, op: BinOp, val: ValueId, n: i128, fail_bb: BlockId, span: Span) {
        let n = self.emit_ty(self.val_ty(val), SsaOp::ConstInt(n), span);
        let holds = self.binary(&TypeExpr::Bool, op, val, n, span);
        self.go_on_if(holds, fail_bb);
    }

    fn go_on_if(&mut self, cond: ValueId, fail_bb: BlockId) {
        let then_bb = self.new_block("pat_ok");
        let branch = Terminator::Branch {
            cond,
            then_bb,
            else_bb: fail_bb,
        };
        self.set_term(self.cur_bb, branch);
        self.cur_bb = then_bb;
    }
}

fn matches_all(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Wildcard | Pattern::Bind(_) => true,
        Pattern::Or(parts) => parts.iter().all(matches_all),
        _ => false,
    }
}
