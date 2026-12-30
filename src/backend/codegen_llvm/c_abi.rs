//! The types and the values of an `extern fn` as C sees them. The declaration and the call read the
//! same functions.

use super::*;

impl LlvmCodegen<'_> {
    /// Empty if C cannot call it: the lowering refuses each call.
    pub(super) fn c_declaration(&self, f: &ExternFnDef) -> String {
        let Some(c) = f.c_signature.as_ref().filter(|c| !c.has_aggregate()) else {
            return String::new();
        };
        let params: Vec<_> = (f.params.iter().zip(&c.params))
            .map(|(p, &c)| self.c_param(c, &p.ty))
            .collect();
        format!(
            "declare {} @{}({})\n",
            self.c_result(c.ret, &f.ret_ty),
            f.link_name,
            params.join(", ")
        )
    }

    /// C reads a whole register for a type that is smaller than an `int`, so the caller extends it.
    pub(super) fn c_param(&self, c: CType, ty: &TypeExpr) -> String {
        let extend = match c {
            CType::U8 | CType::U16 | CType::Bool => " zeroext",
            _ => "",
        };
        format!("{}{extend}", self.c_ty(c, ty))
    }

    pub(super) fn c_result(&self, c: CType, ty: &TypeExpr) -> String {
        match ty {
            TypeExpr::Unit => "void".into(),
            _ => self.c_ty(c, ty),
        }
    }

    fn c_ty(&self, c: CType, ty: &TypeExpr) -> String {
        match c {
            CType::U8 => "i8".into(),
            CType::U16 => "i16".into(),
            CType::U32 | CType::I32 => "i32".into(),
            CType::F32 => "float".into(),
            CType::Bool | CType::Word | CType::Aggregate => self.llvm_ty(ty),
        }
    }

    pub(super) fn value_to_c(&mut self, val: &LlvmVal, c: CType, ir: &mut String) -> String {
        let cast = match c {
            CType::U8 | CType::U16 | CType::U32 | CType::I32 => "trunc",
            CType::F32 => "fptrunc",
            CType::Bool | CType::Word | CType::Aggregate => return val.reg.clone(),
        };
        let (from, to) = (self.llvm_ty(&val.ty), self.c_ty(c, &val.ty));
        self.cast(cast, &from, &val.reg, &to, ir)
    }

    pub(super) fn value_from_c(&mut self, reg: String, c: CType, ir: &mut String) -> String {
        let (cast, ty) = match c {
            CType::U8 | CType::U16 | CType::U32 => ("zext", TypeExpr::U64),
            CType::I32 => ("sext", TypeExpr::I64),
            CType::F32 => ("fpext", TypeExpr::F64),
            CType::Bool | CType::Word | CType::Aggregate => return reg,
        };
        let (from, to) = (self.c_ty(c, &ty), self.llvm_ty(&ty));
        self.cast(cast, &from, &reg, &to, ir)
    }

    fn cast(&mut self, op: &str, from: &str, reg: &str, to: &str, ir: &mut String) -> String {
        let out = self.tmp();
        ir.push_str(&format!("  {out} = {op} {from} {reg} to {to}\n"));
        out
    }
}
