//! Component types, WIT and core adapters share one checked signature.
use super::codegen_wasm::{
    component_core, write_i64_sleb, write_section, write_str, write_u32_leb,
};
use crate::ast::{FnDef, Item, Module, ParamMode, TypeExpr};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub(super) enum Abi {
    Bool,
    Signed,
    Unsigned,
    Float,
    Text,
    Bytes,
    Record(String, Vec<(String, Abi)>),
    Result(Box<Abi>, Box<Abi>),
}

pub(super) struct Signature {
    pub params: Vec<Abi>,
    pub result: Option<Abi>,
}

impl Abi {
    pub fn dynamic(&self) -> bool {
        matches!(self, Self::Bytes | Self::Text)
    }
    fn resolve(
        module: &Module,
        ty: &TypeExpr,
        input: bool,
        visiting: &mut BTreeSet<String>,
    ) -> Result<Self, String> {
        let unsupported = || format!("unsupported type '{}' in component signature", ty.display());
        Ok(match ty {
            TypeExpr::Bool => Self::Bool,
            TypeExpr::I64 => Self::Signed,
            TypeExpr::U64 => Self::Unsigned,
            TypeExpr::F64 => Self::Float,
            TypeExpr::Str if input => Self::Text,
            TypeExpr::Named(n) if input && n == "Bytes" => {
                // The linker lets local declarations shadow the standard library.
                for item in &module.items {
                    match item {
                        Item::Struct(s)
                            if s.name == "Bytes"
                                && (s.fields.len() != 1
                                    || s.fields[0].ty.display() != "Vec<u8>") =>
                        {
                            return Err(unsupported());
                        }
                        Item::Typestate(t) if t.name == "Bytes" => return Err(unsupported()),
                        Item::TypeAlias(a) if a.name == "Bytes" => return Err(unsupported()),
                        _ => {}
                    }
                }
                Self::Bytes
            }
            TypeExpr::Named(n) if n.starts_with("Result<") => {
                for item in &module.items {
                    match item {
                        Item::Typestate(t) if t.name == "Result" => {
                            if t.type_params.len() != 2
                                || t.variants.len() != 2
                                || t.variants
                                    .iter()
                                    .zip(["Ok", "Err"])
                                    .zip(&t.type_params)
                                    .any(|((v, name), param)| {
                                        v.name != name
                                            || v.fields.len() != 1
                                            || v.fields[0].ty.display() != *param
                                    })
                            {
                                return Err(unsupported());
                            }
                        }
                        Item::Struct(s) if s.name == "Result" => return Err(unsupported()),
                        Item::TypeAlias(a) if a.name == "Result" => return Err(unsupported()),
                        _ => {}
                    }
                }
                let (_, args) =
                    crate::opt::generic_types::parse_generic_inst_str(n).ok_or_else(unsupported)?;
                let [ok, err] = args.as_slice() else {
                    return Err(unsupported());
                };
                Self::Result(
                    Box::new(Self::resolve(module, ok, false, visiting)?),
                    Box::new(Self::resolve(module, err, false, visiting)?),
                )
            }
            TypeExpr::Named(n) if n != "Bytes" => {
                let def = module
                    .items
                    .iter()
                    .find_map(|i| match i {
                        Item::Struct(s) if &s.name == n => Some(s),
                        _ => None,
                    })
                    .ok_or_else(unsupported)?;
                if !def.type_params.is_empty()
                    || def.fields.is_empty()
                    || def.fields.iter().any(|f| f.is_priv)
                    || !visiting.insert(n.clone())
                {
                    return Err(unsupported());
                }
                let mut names = BTreeSet::new();
                let mut fields = Vec::new();
                for f in &def.fields {
                    fields.push((
                        identifier(&f.name, &mut names)?,
                        Self::resolve(module, &f.ty, false, visiting)?,
                    ));
                }
                visiting.remove(n);
                Self::Record(n.clone(), fields)
            }
            _ => return Err(unsupported()),
        })
    }
}

#[derive(Default)]
struct Interface {
    sections: Vec<u8>,
    next: u32,
    records: BTreeMap<String, (u32, String)>,
    names: BTreeSet<String>,
    declarations: String,
    functions: String,
}

impl Interface {
    fn define(&mut self, body: &[u8]) -> u32 {
        let idx = self.next;
        self.next += 1;
        write_section(&mut self.sections, 7, body);
        idx
    }
    fn value(&mut self, ty: &Abi, out: &mut Vec<u8>) -> Result<String, String> {
        let (tag, name) = match ty {
            Abi::Bool => (0x7f, "bool"),
            Abi::Signed => (0x78, "s64"),
            Abi::Unsigned => (0x77, "u64"),
            Abi::Float => (0x75, "f64"),
            Abi::Text => (0x73, "string"),
            Abi::Bytes => {
                write_i64_sleb(out, self.define(&[1, 0x70, 0x7d]).into());
                return Ok("list<u8>".into());
            }
            Abi::Result(ok, err) => {
                let mut body = vec![1, 0x6a, 1];
                let ok = self.value(ok, &mut body)?;
                body.push(1);
                let err = self.value(err, &mut body)?;
                write_i64_sleb(out, self.define(&body).into());
                return Ok(format!("result<{ok}, {err}>"));
            }
            Abi::Record(source, fields) => {
                if !self.records.contains_key(source) {
                    let name = identifier(source, &mut self.names)?;
                    let mut body = vec![1, 0x72];
                    write_u32_leb(&mut body, fields.len() as u32);
                    let mut decl = format!("    record {} {{\n", wit_name(&name));
                    for (field, t) in fields {
                        write_str(&mut body, field);
                        decl.push_str(&format!(
                            "        {}: {},\n",
                            wit_name(field),
                            self.value(t, &mut body)?
                        ));
                    }
                    self.declarations.push_str(&decl);
                    self.declarations.push_str("    }\n");
                    // WIT world records introduce an equality-bounded type import.
                    let idx = self.define(&body);
                    let mut import = vec![1, 0];
                    write_str(&mut import, &name);
                    import.extend([3, 0]);
                    write_u32_leb(&mut import, idx);
                    write_section(&mut self.sections, 10, &import);
                    self.records
                        .insert(source.clone(), (self.next, wit_name(&name)));
                    self.next += 1;
                }
                let (idx, name) = &self.records[source];
                write_i64_sleb(out, (*idx).into());
                return Ok(name.clone());
            }
        };
        out.push(tag);
        Ok(name.into())
    }
    fn signature(
        &mut self,
        module: &Module,
        f: &FnDef,
        name: &str,
    ) -> Result<(Signature, u32), String> {
        if !f.uses.is_empty() || !f.fails.is_empty() {
            return Err("expected a function without uses or fails clauses".into());
        }
        let mut body = vec![1, 0x40];
        write_u32_leb(&mut body, f.params.len() as u32);
        let mut names = BTreeSet::new();
        let mut params = Vec::new();
        let mut args = Vec::new();
        for p in &f.params {
            if p.mode != ParamMode::Read {
                return Err(format!("parameter '{}' must be passed by value", p.name));
            }
            let n = identifier(&p.name, &mut names)?;
            write_str(&mut body, &n);
            let ty = Abi::resolve(module, &p.ty, true, &mut BTreeSet::new())?;
            args.push(format!("{}: {}", wit_name(&n), self.value(&ty, &mut body)?));
            params.push(ty);
        }
        let mut wit = format!("    export {}: func({})", wit_name(name), args.join(", "));
        let result = if f.ret_ty == TypeExpr::Unit {
            body.extend([1, 0]);
            None
        } else {
            body.push(0);
            let ty = Abi::resolve(module, &f.ret_ty, false, &mut BTreeSet::new())?;
            wit.push_str(" -> ");
            wit.push_str(&self.value(&ty, &mut body)?);
            Some(ty)
        };
        self.functions.push_str(&wit);
        self.functions.push_str(";\n");
        Ok((Signature { params, result }, self.define(&body)))
    }
}

pub(crate) fn build(module: &Module, exports: &[String], output: &Path) -> Result<(), String> {
    let mut interface = Interface::default();
    let mut signatures = BTreeMap::new();
    let mut aliases = Vec::new();
    let mut lifts = Vec::new();
    let mut public = Vec::new();
    let count = exports.len() as u32;
    for section in [&mut lifts, &mut public] {
        write_u32_leb(section, count)
    }
    let mut memory = false;
    let mut realloc = false;
    for (idx, source) in exports.iter().enumerate() {
        let f = module
            .items
            .iter()
            .find_map(|i| match i {
                Item::Fn(f) if &f.name == source => Some(f),
                _ => None,
            })
            .ok_or_else(|| format!("unknown component export '{source}'"))?;
        let name = identifier(source, &mut interface.names)?;
        let (sig, ty) = interface
            .signature(module, f, &name)
            .map_err(|e| format!("cannot export '{source}' as a component function: {e}"))?;
        aliases.extend([0, 0, 1, 0]);
        write_str(&mut aliases, source);
        lifts.extend([0, 0]);
        write_u32_leb(&mut lifts, idx as u32);
        let dynamic = sig.params.iter().any(Abi::dynamic);
        let indirect = sig.result.as_ref().is_some_and(|r| r.flat().len() > 1);
        if dynamic || indirect {
            memory = true;
            lifts.extend([if dynamic { 2 } else { 1 }, 3, 0]);
            if dynamic {
                realloc = true;
                lifts.push(4);
                write_u32_leb(&mut lifts, count)
            }
        } else {
            lifts.push(0)
        }
        write_u32_leb(&mut lifts, ty);
        signatures.insert(source.clone(), sig);
        public.push(0);
        write_str(&mut public, &name);
        public.push(1);
        write_u32_leb(&mut public, idx as u32);
        public.push(0);
    }
    let mut section = Vec::new();
    write_u32_leb(&mut section, count + memory as u32 + realloc as u32);
    section.extend(aliases);
    if memory {
        section.extend([0, 2, 1, 0]);
        write_str(&mut section, "component:memory")
    }
    if realloc {
        section.extend([0, 0, 1, 0]);
        write_str(&mut section, "component:realloc")
    }
    let core = component_core(module, &signatures)?;
    let mut bytes = b"\0asm\x0d\0\x01\0".to_vec();
    write_section(&mut bytes, 1, &core);
    write_section(&mut bytes, 2, &[1, 0, 0, 0]);
    write_section(&mut bytes, 6, &section);
    bytes.extend(interface.sections);
    write_section(&mut bytes, 8, &lifts);
    write_section(&mut bytes, 11, &public);
    let wit = format!(
        "package axiom:library;\n\nworld library {{\n{}{}}}\n",
        interface.declarations, interface.functions
    );
    let sidecar = output.with_extension("wit");
    super::codegen_llvm::ensure_output_dir(output)?;
    fs::write(output, bytes).map_err(|e| format!("{}: {e}", output.display()))?;
    fs::write(&sidecar, wit).map_err(|e| format!("{}: {e}", sidecar.display()))
}
fn identifier(source: &str, names: &mut BTreeSet<String>) -> Result<String, String> {
    let name = source.to_ascii_lowercase().replace('_', "-");
    if !name.split('-').all(|word| {
        word.starts_with(|c: char| c.is_ascii_lowercase())
            && word.bytes().all(|b| b.is_ascii_alphanumeric())
    }) {
        return Err(format!(
            "'{source}' cannot be represented as a WIT identifier"
        ));
    }
    if !names.insert(name.clone()) {
        return Err(format!(
            "'{source}' conflicts with another WIT name '{name}'"
        ));
    }
    Ok(name)
}

// Percent escapes are part of the WIT text syntax only.
fn wit_name(name: &str) -> String {
    match name {
        "as" | "async" | "bool" | "borrow" | "char" | "constructor" | "enum" | "error-context"
        | "export" | "f32" | "f64" | "flags" | "from" | "func" | "future" | "import"
        | "include" | "interface" | "list" | "map" | "option" | "own" | "package" | "record"
        | "resource" | "result" | "s8" | "s16" | "s32" | "s64" | "static" | "stream" | "string"
        | "tuple" | "type" | "u8" | "u16" | "u32" | "u64" | "use" | "variant" | "with"
        | "world" => format!("%{name}"),
        _ => name.into(),
    }
}
