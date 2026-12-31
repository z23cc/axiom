use super::*;
use crate::ssa::{SsaLowering, SsaOp};
use sha2::{Digest, Sha256};
use std::fmt::Write;

fn check_name(name: &str) -> Result<(), String> {
    const RESERVED: &str =
        "auto break case char const continue default do double else enum extern \
        float for goto if inline int long register restrict return short signed sizeof static \
        struct switch typedef union unsigned void volatile while bool true false alignas alignof \
        constexpr nullptr static_assert thread_local typeof typeof_unqual \
        and and_eq asm bitand bitor catch char8_t char16_t char32_t class compl concept \
        consteval constinit const_cast co_await co_return co_yield decltype delete dynamic_cast \
        explicit export friend mutable namespace new noexcept not not_eq operator or or_eq \
        private protected public reinterpret_cast requires static_cast template this throw try \
        typeid typename using virtual wchar_t xor xor_eq";
    // <stdint.h> defines both integer typedefs and object-like limit macros.
    let stem = name.strip_suffix("_t").map(str::to_ascii_uppercase);
    let limit = ["_MIN", "_MAX", "_WIDTH", "_C"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix));
    let stdint = stem.as_deref().or(limit).is_some_and(|base| {
        if matches!(base, "PTRDIFF" | "SIG_ATOMIC" | "SIZE" | "WCHAR" | "WINT") {
            return true;
        }
        let Some(width) = base.trim_start_matches('U').strip_prefix("INT") else {
            return false;
        };
        let width = width
            .strip_prefix("_LEAST")
            .or_else(|| width.strip_prefix("_FAST"))
            .unwrap_or(width);
        matches!(width, "PTR" | "MAX" | "8" | "16" | "32" | "64")
    });
    if !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        || name.starts_with("axiom_")
        || stdint
        || RESERVED.split_whitespace().any(|word| word == name)
    {
        return Err("invalid or reserved C symbol".into());
    }

    Ok(())
}

fn unsupported(ty: &TypeExpr) -> String {
    format!("unsupported C ABI type '{}'", ty.display())
}

#[derive(Default)]
struct Header {
    types: BTreeMap<String, String>,
    declarations: String,
    ir: String,
}

impl LlvmCodegen<'_> {
    // The C side uses pointers for aggregates, avoiding platform-specific
    // by-value register classification. Plain records share LLVM's layout.
    fn c_type(
        &self,
        ty: &TypeExpr,
        header: &mut Header,
        allow_result: bool,
    ) -> Result<String, String> {
        let name = match ty {
            TypeExpr::U64 => return Ok("uint64_t".into()),
            TypeExpr::I64 => return Ok("int64_t".into()),
            TypeExpr::Bool => return Ok("bool".into()),
            TypeExpr::F64 => return Ok("double".into()),
            TypeExpr::Named(n) if n != "Bytes" => n,
            _ => return Err(unsupported(ty)),
        };
        let is_result = allow_result && name.starts_with("Result$");
        let c = if is_result {
            format!("axiom_result_{}", name[7..].replace('$', "_"))
        } else {
            check_name(name).map_err(|_| unsupported(ty))?;
            format!("axiom_{name}")
        };
        if let Some(old) = header.types.get(&c) {
            if old != name {
                return Err(format!("conflicting C type '{c}'"));
            }
            return Ok(c);
        }
        let mut fields = String::new();
        if is_result {
            let ts = self
                .typestates
                .get(name.as_str())
                .ok_or_else(|| unsupported(ty))?;
            if ts.variants.len() != 2 {
                return Err(unsupported(ty));
            }
            let mut layout = vec!["i1".to_owned()];
            fields.push_str(" bool is_ok;");
            for (v, kind, field) in [
                (&ts.variants[0], "Ok", "ok"),
                (&ts.variants[1], "Err", "err"),
            ] {
                if v.name != kind || v.fields.len() != 1 {
                    return Err(unsupported(ty));
                }
                let payload = &v.fields[0].ty;
                let ct = self.c_type(payload, header, false)?;
                write!(fields, " {ct} {field};").unwrap();
                layout.push(self.llvm_ty(payload));
            }
            writeln!(header.ir, "%c.{name} = type {{ {} }}", layout.join(", ")).unwrap();
        } else {
            let s = self
                .structs
                .get(name.as_str())
                .ok_or_else(|| unsupported(ty))?;
            if s.fields.is_empty() {
                return Err(unsupported(ty));
            }
            for field in &s.fields {
                if field.is_priv {
                    return Err(unsupported(ty));
                }
                check_name(&field.name)?;
                let ct = self.c_type(&field.ty, header, false)?;
                write!(fields, " {ct} {};", field.name).unwrap();
            }
        }
        // Guard the complete declaration so incompatible same-name types still
        // reach the C compiler and trigger a redefinition diagnostic.
        let declaration = format!("typedef struct {{{fields} }} {c};");
        let guard = format!("AXIOM_TYPE_{:X}", Sha256::digest(declaration.as_bytes()));
        writeln!(
            header.declarations,
            "#ifndef {guard}\n#define {guard}\n{declaration}\n#endif"
        )
        .unwrap();
        header.types.insert(c.clone(), name.clone());
        Ok(c)
    }

    // A borrowed view may only reach synchronous, length-aware reads.
    // Check the transitive lowered calls, including helpers and methods.
    fn check_reads(
        &self,
        f: &FnDef,
        lowering: &SsaLowering<'_>,
        seen: &mut BTreeSet<String>,
    ) -> Result<(), String> {
        if !seen.insert(f.name.clone()) {
            return Ok(());
        }
        let (ssa, _) = lowering.lower_full_native(f, &mut 0)?;
        for inst in ssa.blocks.iter().flat_map(|b| &b.insts) {
            match &inst.op {
                SsaOp::Call { callee, .. } => {
                    let target = self
                        .fns
                        .get(callee.as_str())
                        .ok_or_else(|| format!("unknown borrowed call '{callee}'"))?;
                    self.check_reads(target, lowering, seen)?;
                }
                SsaOp::RuntimeCall { callee, .. }
                    if matches!(
                        callee.as_str(),
                        "axiom_str_len"
                            | "axiom_str_byte_at"
                            | "axiom_str_eq"
                            | "axiom_str_contains"
                            | "axiom_str_count_byte"
                            | "axiom_str_find_byte"
                            | "axiom_str_parse_u64_at"
                            | "axiom_str_eq_slice"
                            | "axiom_str_slice_eq"
                            | "axiom_vec_u8_len"
                            | "axiom_vec_u8_get"
                            | "axiom_vec_u8_get_unchecked"
                    ) => {}
                SsaOp::RuntimeCall { callee, .. } => {
                    return Err(format!(
                        "borrowed input requires read-only calls, found '{callee}'"
                    ))
                }
                SsaOp::ExternCall { .. }
                | SsaOp::MethodCall { .. }
                | SsaOp::FnAddr(_)
                | SsaOp::Print { .. }
                | SsaOp::ParForCall { .. }
                | SsaOp::ParallelCall { .. }
                | SsaOp::TableOp(_)
                | SsaOp::VecSet { .. }
                | SsaOp::GlobalAuditRecord => {
                    return Err("borrowed input requires synchronous read-only operations".into())
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn result_in(&mut self, name: &str, i: usize, ir: &mut String) {
        let ts = self.typestates[name];
        writeln!(
            ir,
            "  %flag{i} = load i1, ptr %arg{i}\n  br i1 %flag{i}, label %ok{i}, label %err{i}"
        )
        .unwrap();
        let mut arms = Vec::new();
        for (tag, arm) in ["ok", "err"].iter().enumerate() {
            let ty = &ts.variants[tag].fields[0].ty;
            let lt = self.llvm_ty(ty);
            let reg = self.tmp();
            writeln!(ir,"{arm}{i}:\n  %p{arm}{i} = getelementptr %c.{name}, ptr %arg{i}, i32 0, i32 {}\n  {reg} = load {lt}, ptr %p{arm}{i}",tag+1).unwrap();
            let mut words = vec![];
            self.pack_val_to_i64_words(&reg, ty, &mut words, ir);
            let mut agg = self.tmp();
            writeln!(
                ir,
                "  {agg} = insertvalue %ts.{name} zeroinitializer, i64 {tag}, 0"
            )
            .unwrap();
            for (idx, w) in words.iter().enumerate() {
                let next = self.tmp();
                writeln!(
                    ir,
                    "  {next} = insertvalue %ts.{name} {agg}, i64 {w}, 1, {idx}"
                )
                .unwrap();
                agg = next;
            }
            writeln!(ir, "  br label %join{i}").unwrap();
            arms.push(format!("[ {agg}, %{arm}{i} ]"));
        }
        writeln!(ir, "join{i}:\n  %v{i} = phi %ts.{name} {}", arms.join(", ")).unwrap();
    }

    fn result_out(&mut self, name: &str, ir: &mut String) {
        let ts = self.typestates[name];
        writeln!(ir,"  %tag = extractvalue %ts.{name} %result, 0\n  %isok = icmp eq i64 %tag, 0\n  store %c.{name} zeroinitializer, ptr %out\n  store i1 %isok, ptr %out\n  br i1 %isok, label %ok, label %err").unwrap();
        for (tag, arm) in ["ok", "err"].iter().enumerate() {
            let ty = &ts.variants[tag].fields[0].ty;
            writeln!(ir, "{arm}:").unwrap();
            let reg = self.unpack_variant_words_to_ty("%result", name, &mut 0, ty, ir);
            writeln!(ir,"  %p{arm} = getelementptr %c.{name}, ptr %out, i32 0, i32 {}\n  store {} {reg}, ptr %p{arm}\n  ret void",tag+1,self.llvm_ty(ty)).unwrap();
        }
    }

    pub(super) fn emit_exports(
        &mut self,
        exports: &[String],
        header: &mut String,
        ir: &mut String,
        lowering: &SsaLowering<'_>,
    ) -> Result<(), String> {
        let mut h = Header::default();
        let mut checked = BTreeSet::new();
        let mut wrappers = String::new();
        ir.push_str("declare ptr @axiom_borrow_str(ptr, ptr, i64)\ndeclare void @axiom_end_borrow_str()\ndeclare void @axiom_borrow_bytes(ptr, ptr, i64)\n");
        for name in exports {
            let f = self
                .fns
                .get(name.as_str())
                .copied()
                .ok_or_else(|| format!("unknown export '{name}'"))?;
            self.emit_export(f, &mut h, &mut wrappers, lowering, &mut checked)
                .map_err(|reason| format!("cannot export '{name}': {reason}"))?;
        }
        header.push_str(&h.declarations);
        // GEP requires a sized type at its first use.
        ir.push_str(&h.ir);
        ir.push_str(&wrappers);
        Ok(())
    }

    fn emit_export(
        &mut self,
        f: &FnDef,
        h: &mut Header,
        ir: &mut String,
        lowering: &SsaLowering<'_>,
        checked: &mut BTreeSet<String>,
    ) -> Result<(), String> {
        let name = &f.name;
        check_name(name)?;
        let mut c_params = Vec::new();
        let mut params = Vec::new();
        let mut args = Vec::new();
        let mut body = String::new();
        let mut borrows = 0;
        let mut reads = false;
        for (i, p) in f.params.iter().enumerate() {
            if p.mode != ParamMode::Read {
                return Err(format!("parameter '{}' must be passed by value", p.name));
            }
            let ty = &p.ty;
            let lt = self.llvm_ty(ty);
            if *ty == TypeExpr::Str || matches!(ty,TypeExpr::Named(n) if n=="Bytes") {
                reads = true;
                let text = *ty == TypeExpr::Str;
                let elem = if text { "char" } else { "uint8_t" };
                c_params.push(format!("const {elem} *arg{i}, uint64_t arg{i}_len"));
                params.push(format!("ptr %arg{i}, i64 %len{i}"));
                if text {
                    borrows += 1;
                    writeln!(body,"  %frame{i} = alloca {{ ptr, i64, ptr }}\n  %v{i} = call ptr @axiom_borrow_str(ptr %frame{i}, ptr %arg{i}, i64 %len{i})").unwrap();
                } else {
                    let bytes = self.structs.get("Bytes").ok_or_else(|| unsupported(ty))?;
                    if !matches!(bytes.fields.as_slice(), [field] if field.name == "data"
                        && field.is_priv && field.ty == TypeExpr::Named("Vec<u8>".into()))
                    {
                        return Err(unsupported(ty));
                    }
                    writeln!(body,"  %view{i} = alloca {{ ptr, i64, i64, ptr, i32, i32 }}\n  call void @axiom_borrow_bytes(ptr %view{i}, ptr %arg{i}, i64 %len{i})\n  %v{i} = insertvalue %struct.Bytes zeroinitializer, ptr %view{i}, 0").unwrap();
                }
            } else {
                let ct = self.c_type(ty, h, true)?;
                if let TypeExpr::Named(n) = ty {
                    c_params.push(format!("const {ct} *arg{i}"));
                    params.push(format!("ptr %arg{i}"));
                    if n.starts_with("Result$") {
                        self.result_in(n, i, &mut body)
                    } else {
                        writeln!(body, "  %v{i} = load {lt}, ptr %arg{i}").unwrap();
                    }
                } else {
                    c_params.push(format!("{ct} arg{i}"));
                    let attr = if *ty == TypeExpr::Bool {
                        " zeroext"
                    } else {
                        ""
                    };
                    params.push(format!("{lt}{attr} %v{i}"));
                }
            }
            args.push(format!("{lt} %v{i}"));
        }
        let ret = &f.ret_ty;
        let lt = self.llvm_ty(ret);
        writeln!(
            body,
            "  %result = call {lt} @axiom_fn_{name}({})",
            args.join(", ")
        )
        .unwrap();
        for _ in 0..borrows {
            body.push_str("  call void @axiom_end_borrow_str()\n");
        }
        let mut c_ret = "void".to_string();
        let mut ir_ret = "void".to_string();
        if *ret == TypeExpr::Unit {
            body.push_str("  ret void\n");
        } else {
            let ct = self.c_type(ret, h, true)?;
            if let TypeExpr::Named(n) = ret {
                c_params.push(format!("{ct} *out"));
                params.push("ptr %out".into());
                if n.starts_with("Result$") {
                    self.result_out(n, &mut body)
                } else {
                    writeln!(body, "  store {lt} %result, ptr %out\n  ret void").unwrap();
                }
            } else {
                c_ret = ct;
                ir_ret = if *ret == TypeExpr::Bool {
                    "zeroext i1".into()
                } else {
                    lt.clone()
                };
                writeln!(body, "  ret {lt} %result").unwrap();
            }
        }
        if reads {
            self.check_reads(f, lowering, checked)?;
        }
        if c_params.is_empty() {
            c_params.push("void".into())
        }
        writeln!(h.declarations, "{c_ret} {name}({});", c_params.join(", ")).unwrap();
        writeln!(
            ir,
            "define {ir_ret} @{name}({}) {{\nentry:\n{body}}}\n",
            params.join(", ")
        )
        .unwrap();
        Ok(())
    }
}
