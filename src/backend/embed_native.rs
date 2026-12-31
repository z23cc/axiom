//! LLVM library entry points and their matching C declarations.
use super::codegen_llvm as llvm;
use crate::ast::{FnDef, Item, Module, ParamMode, TypeExpr};
use crate::util::own_folder::Scratch;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;

pub(crate) fn build(
    module: &Module,
    exports: &[String],
    output: &Path,
    is_static: bool,
    inputs: &[OsString],
) -> Result<(), String> {
    let mut header = String::from(
        "#pragma once\n#include <stdint.h>\n#include <stdbool.h>\n\n#ifdef __cplusplus\nextern \"C\" {\n#endif\n",
    );
    let mut wrappers = String::new();
    for name in exports {
        let function = module
            .items
            .iter()
            .find_map(|item| match item {
                Item::Fn(f) if f.name == *name => Some(f),
                _ => None,
            })
            .ok_or_else(|| format!("unknown export '{name}'"))?;
        emit_export(function, &mut header, &mut wrappers)
            .map_err(|reason| format!("cannot export '{name}': {reason}"))?;
    }
    header.push_str("#ifdef __cplusplus\n}\n#endif\n");

    let ir = llvm::emit_module(module, &Default::default(), None, Some(&wrappers))?.0;
    let scratch = Scratch::new()?;
    let dir = scratch.path();
    let source = dir.join("library.ll");
    fs::write(&source, &ir).map_err(|e| format!("writing library IR: {e}"))?;
    llvm::ensure_output_dir(output)?;
    let mut clang = llvm::clang();
    clang
        .args(["-O3", "-fPIC", "-Wno-override-module"])
        .arg(&source);
    if is_static {
        let object = dir.join("library.o");
        clang.args(["-c", "-o"]).arg(&object);
        llvm::run_clang(clang)?;
        archive(dir, &object, output)?;
    } else {
        // Only the selected entry points are public, including when extra objects are linked.
        if cfg!(target_os = "macos") {
            clang.arg("-dynamiclib");
            for name in exports {
                clang.arg(format!("-Wl,-exported_symbol,_{name}"));
            }
        } else {
            let script = dir.join("exports.map");
            let symbols = format!("{{ global: {}; local: *; }};\n", exports.join("; "));
            fs::write(&script, symbols).map_err(|e| format!("writing export list: {e}"))?;
            clang
                .args([
                    "-shared",
                    "-Wl,-z,defs",
                    "-Xlinker",
                    "--version-script",
                    "-Xlinker",
                ])
                .arg(script);
        }
        clang.args(inputs);
        llvm::link_runtime(&mut clang, &source, Some(&ir))?;
        clang.arg("-o").arg(output);
        llvm::run_clang(clang)?;
    }
    let path = output.with_extension("h");
    fs::write(&path, header).map_err(|e| format!("writing {}: {e}", path.display()))
}

fn archive(dir: &Path, object: &Path, output: &Path) -> Result<(), String> {
    let runtime = llvm::cached_runtime_archive_path()?;
    let archive = dir.join("library.a");
    let mut cmd = if cfg!(target_os = "macos") {
        let mut cmd = Command::new("libtool");
        cmd.args(["-static", "-o"]).arg(&archive).arg(runtime);
        cmd
    } else {
        // ar cannot resolve members of a nested archive. Add our object to a fresh copy.
        fs::copy(runtime, &archive).map_err(|e| format!("copying runtime archive: {e}"))?;
        let mut cmd = Command::new("ar");
        cmd.arg("rcs").arg(&archive);
        cmd
    };
    let result = cmd
        .arg(object)
        .output()
        .map_err(|e| format!("creating static library: {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "creating static library: {}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    fs::copy(&archive, output).map_err(|e| format!("writing {}: {e}", output.display()))?;
    Ok(())
}

fn scalar(ty: &TypeExpr) -> Result<(&'static str, &'static str), String> {
    match ty {
        TypeExpr::U64 => Ok(("uint64_t", "i64")),
        TypeExpr::I64 => Ok(("int64_t", "i64")),
        TypeExpr::F64 => Ok(("double", "double")),
        TypeExpr::Bool => Ok(("bool", "i1")),
        _ => Err(format!(
            "unsupported C ABI type '{}', expected u64, i64, f64 or bool",
            ty.display()
        )),
    }
}

fn emit_export(f: &FnDef, header: &mut String, wrappers: &mut String) -> Result<(), String> {
    let name = &f.name;
    const RESERVED: &str =
        "auto break case char const continue default do double else enum extern \
        float for goto if inline int long register restrict return short signed sizeof static \
        struct switch typedef union unsigned void volatile while bool true false alignas alignof \
        constexpr nullptr static_assert thread_local typeof typeof_unqual int64_t uint64_t";
    if !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        || name.starts_with("axiom_")
        || RESERVED.split_whitespace().any(|word| word == name)
    {
        return Err("invalid or reserved C symbol".into());
    }

    let mut c_params = Vec::new();
    let mut params = Vec::new();
    let mut args = Vec::new();
    for (i, p) in f.params.iter().enumerate() {
        if p.mode != ParamMode::Read {
            return Err(format!("parameter '{}' must be passed by value", p.name));
        }
        let (c, ir) = scalar(&p.ty)?;
        let attr = if p.ty == TypeExpr::Bool {
            " zeroext"
        } else {
            ""
        };
        c_params.push(format!("{c} arg{i}"));
        params.push(format!("{ir}{attr} %arg{i}"));
        args.push(format!("{ir} %arg{i}"));
    }
    if c_params.is_empty() {
        c_params.push("void".into());
    }

    // Axiom represents unit as a word. A C caller expects no result.
    let (c, result, body) = if f.ret_ty == TypeExpr::Unit {
        (
            "void",
            "void".into(),
            format!("call i64 @axiom_fn_{name}({})\n  ret void", args.join(", ")),
        )
    } else {
        let (c, ir) = scalar(&f.ret_ty)?;
        let attr = if f.ret_ty == TypeExpr::Bool {
            "zeroext "
        } else {
            ""
        };
        (
            c,
            format!("{attr}{ir}"),
            format!(
                "%result = call {ir} @axiom_fn_{name}({})\n  ret {ir} %result",
                args.join(", ")
            ),
        )
    };
    header.push_str(&format!("{c} {name}({});\n", c_params.join(", ")));
    wrappers.push_str(&format!(
        "define {result} @{name}({}) {{\nentry:\n  {body}\n}}\n\n",
        params.join(", ")
    ));
    Ok(())
}
