//! Standalone WebAssembly components with scalar canonical ABI exports.
use super::codegen_wasm::{component_core, write_section, write_str, write_u32_leb};
use crate::ast::{FnDef, Item, Module, ParamMode, TypeExpr};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

pub(crate) fn build(module: &Module, exports: &[String], output: &Path) -> Result<(), String> {
    let mut wit = String::from("package axiom:library;\n\nworld library {\n");
    let mut names = BTreeSet::new();
    let mut aliases = Vec::new();
    let mut types = Vec::new();
    let mut lifts = Vec::new();
    let mut public = Vec::new();
    for section in [&mut aliases, &mut types, &mut lifts, &mut public] {
        write_u32_leb(section, exports.len() as u32);
    }

    // One alias, type and lift per export in the same order, so all three
    // index spaces agree. Export after lifting every function: an export
    // itself also introduces a component function index.
    for (idx, source) in exports.iter().enumerate() {
        let f = module
            .items
            .iter()
            .find_map(|item| match item {
                Item::Fn(f) if &f.name == source => Some(f),
                _ => None,
            })
            .ok_or_else(|| format!("unknown component export '{source}'"))?;
        let name = identifier(source, &mut names)?;
        let signature = signature(f, &mut types)
            .map_err(|e| format!("cannot export '{source}' as a component function: {e}"))?;
        wit.push_str(&format!("    export {}: {signature};\n", wit_name(&name)));

        aliases.extend([0, 0, 1, 0]); // alias core func from instance 0
        write_str(&mut aliases, source);

        lifts.extend([0, 0]); // canon lift
        write_u32_leb(&mut lifts, idx as u32);
        lifts.push(0); // no memory or realloc options for flat scalars
        write_u32_leb(&mut lifts, idx as u32);

        public.push(0); // plain external name
        write_str(&mut public, &name);
        public.push(1); // func
        write_u32_leb(&mut public, idx as u32);
        public.push(0); // no type ascription
    }
    wit.push_str("}\n");

    let core = component_core(module, exports)?;
    let mut bytes = b"\0asm\x0d\0\x01\0".to_vec();
    write_section(&mut bytes, 1, &core);
    write_section(&mut bytes, 2, &[1, 0, 0, 0]); // instantiate module 0 without imports
    write_section(&mut bytes, 6, &aliases);
    write_section(&mut bytes, 7, &types);
    write_section(&mut bytes, 8, &lifts);
    write_section(&mut bytes, 11, &public);

    let sidecar = output.with_extension("wit");
    super::codegen_llvm::ensure_output_dir(output)?;
    fs::write(output, bytes).map_err(|e| format!("{}: {e}", output.display()))?;
    fs::write(&sidecar, wit).map_err(|e| format!("{}: {e}", sidecar.display()))
}

fn signature(f: &FnDef, types: &mut Vec<u8>) -> Result<String, String> {
    if !f.uses.is_empty() || !f.fails.is_empty() {
        return Err("expected a function without uses or fails clauses".into());
    }
    // Above MAX_FLAT_PARAMS the canonical ABI passes a pointer instead.
    if f.params.len() > 16 {
        return Err("expected at most 16 scalar parameters".into());
    }
    types.push(0x40); // synchronous function type
    write_u32_leb(types, f.params.len() as u32);
    let mut names = BTreeSet::new();
    let mut args = Vec::new();
    for p in &f.params {
        if p.mode != ParamMode::Read {
            return Err(format!("parameter '{}' must be passed by value", p.name));
        }
        let name = identifier(&p.name, &mut names)?;
        write_str(types, &name);
        let ty = scalar(&p.ty, types)?;
        args.push(format!("{}: {ty}", wit_name(&name)));
    }
    let mut wit = format!("func({})", args.join(", "));
    if f.ret_ty == TypeExpr::Unit {
        types.extend([1, 0]); // no result
    } else {
        types.push(0); // one result
        wit.push_str(" -> ");
        wit.push_str(scalar(&f.ret_ty, types)?);
    }
    Ok(wit)
}

fn scalar(ty: &TypeExpr, types: &mut Vec<u8>) -> Result<&'static str, String> {
    let (tag, name) = match ty {
        TypeExpr::Bool => (0x7f, "bool"),
        TypeExpr::I64 => (0x78, "s64"),
        TypeExpr::U64 => (0x77, "u64"),
        TypeExpr::F64 => (0x75, "f64"),
        _ => {
            return Err(format!(
                "unsupported type '{}'; expected bool, i64, u64 or f64",
                ty.display()
            ))
        }
    };
    types.push(tag);
    Ok(name)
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
