//! Calls of an `extern fn`.

use super::*;

impl FullLowerCtx<'_, '_> {
    /// An integer that the C type of its parameter cannot hold is a fault, never another number.
    pub(super) fn lower_extern_call(
        &mut self,
        f: &ExternFnDef,
        args: &[CallArg],
        env: &mut BTreeMap<String, VarSlot>,
        span: Span,
    ) -> Result<ValueId, String> {
        let signature = f
            .c_signature
            .as_ref()
            .ok_or_else(|| format!("ssa lower: the C types of '{}' are not known", f.link_name))?;
        if signature.has_aggregate() {
            return Err(format!(
                "ssa lower: extern fn '{}' takes or returns a struct, an enum or a union by value; C can only get a number, a `bool`, a `str` or a handle such as `Ptr`",
                f.link_name
            ));
        }
        let mut given = Vec::with_capacity(args.len());
        for arg in args {
            given.push(self.lower_expr(&arg.expr, env)?);
        }
        let mut operands = Vec::with_capacity(args.len());
        for ((val, param), c) in given.into_iter().zip(&f.params).zip(&signature.params) {
            operands.push(self.coerce(val, &param.ty, span));
            let Some((mut least, most)) = c.range() else {
                continue;
            };
            if self.val_ty(val) == TypeExpr::U64 {
                least = 0;
            }
            let val = self.coerce(val, &TypeExpr::U64, span);
            let start = self.int(i128::from(least as u64), span);
            let distance = self.word(BinOp::WrapSub, val, start, span);
            let farthest = self.int(i128::from(most - least), span);
            let outside = self.binary(&TypeExpr::Bool, BinOp::Gt, distance, farthest, span);
            self.overflow_if(outside, span);
        }
        let ret_ty = unwrap_ty(&f.ret_ty);
        let call = SsaOp::ExternCall {
            callee: f.link_name.clone(),
            args: operands,
            ret_ty: ret_ty.clone(),
            c_signature: signature.clone(),
        };
        Ok(self.emit_ty(ret_ty, call, span))
    }
}
