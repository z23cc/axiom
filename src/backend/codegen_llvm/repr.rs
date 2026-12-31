//! Byte layout is distinct from the serialized i64 lanes in NativeTypeLayout.
//! LLVM has packed structs but no per-struct alignas. Materialize the extra
//! padding in the type (including array stride) and align the owning storage.
use super::*;

pub(super) struct Record {
    pub size: usize,
    pub align: usize,
    pub offsets: Vec<usize>,
    pub indices: Vec<usize>,
    llvm_align: usize,
    pub body: String,
}

impl<'a> LlvmCodegen<'a> {
    pub(super) fn record_layout(&mut self, s: &'a StructDef) -> Result<(), String> {
        if self.records.contains_key(s.name.as_str()) {
            return Ok(());
        }
        // NativeTypeLayout has already rejected by-value cycles.
        let packed = s.repr == StructRepr::Packed;
        let mut align = match s.repr {
            StructRepr::C { align: Some(a) } => a,
            _ => 1,
        };
        let mut llvm_align = 1;
        let mut end = 0usize;
        let mut offsets = Vec::new();
        let mut indices = Vec::new();
        let mut fields = Vec::new();
        let overflow = || format!("repr layout of `{}` is too large", s.name);
        for f in &s.fields {
            let ty = self.llvm_ty(&f.ty);
            let (size, required, abi) = if let Some(name) = ty.strip_prefix("%struct.") {
                self.record_layout(self.structs[name])?;
                let nested = &self.records[name];
                (nested.size, nested.align, nested.llvm_align)
            } else if let Some(name) = ty.strip_prefix("%ts.") {
                (
                    8 * (1 + self.layout.typestate_payload_words(name).max(1)),
                    8,
                    8,
                )
            } else if ty == "i1" {
                (1, 1, 1)
            } else {
                (8, 8, 8)
            };
            if !packed {
                align = align.max(required);
                llvm_align = llvm_align.max(abi);
                let offset = end
                    .checked_next_multiple_of(required)
                    .ok_or_else(overflow)?;
                if offset != end.next_multiple_of(abi) {
                    fields.push(format!("[{} x i8]", offset - end));
                }
                end = offset;
            }
            offsets.push(end);
            indices.push(fields.len());
            fields.push(ty);
            end = end.checked_add(size).ok_or_else(overflow)?;
        }
        let size = end.checked_next_multiple_of(align).ok_or_else(overflow)?;
        if size != end.next_multiple_of(llvm_align) {
            fields.push(format!("[{} x i8]", size - end));
        }
        let mut body = format!("{{ {} }}", fields.join(", "));
        if packed {
            body = format!("<{body}>");
        }
        self.records.insert(
            &s.name,
            Record {
                size,
                align,
                offsets,
                indices,
                llvm_align,
                body,
            },
        );
        Ok(())
    }

    pub(super) fn storage_align(&self, ty: &TypeExpr) -> usize {
        match ty {
            TypeExpr::Bool => 1,
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => self.storage_align(inner),
            TypeExpr::Named(n) if self.records.contains_key(n.as_str()) => {
                self.records[n.as_str()].align
            }
            _ => 8,
        }
    }
}
