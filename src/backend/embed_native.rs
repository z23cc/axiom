//! LLVM library entry points and their matching C declarations.
use super::codegen_llvm as llvm;
use crate::ast::{Expr, Item, Module, TypeExpr};
use crate::util::own_folder::Scratch;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;

// Specialization erases security labels and refinements. Reject them
// while they are still visible, including behind a record or Result.
fn check_source_type(
    module: &Module,
    ty: &TypeExpr,
    seen: &mut BTreeSet<String>,
) -> Result<(), String> {
    let fail = || format!("unsupported C ABI type '{}'", ty.display());
    match ty {
        TypeExpr::Secret(..) | TypeExpr::Tainted(_) => return Err(fail()),
        TypeExpr::Named(n) if seen.insert(n.clone()) => {
            if let Some((base, args)) = crate::opt::generic_types::parse_generic_inst_str(n) {
                if base != "Result" {
                    return Err(fail());
                }
                for arg in args {
                    check_source_type(module, &arg, seen)?;
                }
            } else if n != "Bytes" {
                for item in &module.items {
                    match item {
                        Item::TypeAlias(a) if a.name == *n => {
                            if !matches!(a.predicate, Expr::BoolLit(true, _)) {
                                return Err(fail());
                            }
                            check_source_type(module, &a.base_ty, seen)?;
                        }
                        Item::Struct(s) if s.name == *n => {
                            for field in &s.fields {
                                check_source_type(module, &field.ty, seen)?;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn build(
    module: &Module,
    exports: &[String],
    output: &Path,
    is_static: bool,
    inputs: &[OsString],
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for item in &module.items {
        if let Item::Fn(f) = item
            && exports.contains(&f.name)
        {
            for ty in f.params.iter().map(|p| &p.ty).chain([&f.ret_ty]) {
                check_source_type(module, ty, &mut seen)
                    .map_err(|reason| format!("cannot export '{}': {reason}", f.name))?;
            }
        }
    }
    let mut header = String::from(
        "#pragma once\n#include <stdint.h>\n#include <stdbool.h>\n\n#ifdef __cplusplus\nextern \"C\" {\n#endif\n",
    );
    let ir = llvm::emit_module(
        module,
        &Default::default(),
        None,
        Some((exports, &mut header)),
        None,
    )?
    .0;
    header.push_str("#ifdef __cplusplus\n}\n#endif\n");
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
        llvm::link_runtime(&mut clang, &source, Some(&ir), false)?;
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
