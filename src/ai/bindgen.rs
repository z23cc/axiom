//! Production Zero-Trust C Header Bindgen (`axiom bindgen` / MCP `axiom_bindgen`).
//!
//! `clang` reads the header (see `c_header`), so types, values and conditions are those of the C
//! compiler. The module has:
//!   - `#define` integer constants & C `enum` values -> typed Axiom constant accessors
//!   - C functions -> `extern fn`, with a type of the same width for every parameter
//!   - Plain C `struct` definitions -> Axiom `struct` definitions. They do not have the layout of C.
//!   - C create/destroy pairs (`*_open`/`*_close`, `*_new`/`*_free`, `gzopen`/`gzclose`, etc.) ->
//!     Zero-Leak `impl Drop` RAII wrappers
//!   - Every generated binding inherits Axiom's Zero-Trust FFI guarantees:
//!     `uses { Ffi }`, `Tainted<T>` returns, and `Secret<...>` non-leak enforcement!
//!
//! What has no exact form in Axiom is not bound. The report names it with the reason.

mod c_header;

use crate::ai::evidence::is_valid_ident;
use crate::check::check_module;
use crate::json;
use crate::parser::parse_module;
use c_header::Header;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct BoundCConst {
    pub name: String,
    pub value: i128,
    pub ty: String,
}

#[derive(Debug, Clone)]
pub struct BoundCStruct {
    pub name: String,
    pub fields: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct BoundCFunction {
    pub name: String,
    pub params: Vec<(String, String)>,
    pub raw_param_types: Vec<String>,
    pub ret_ty: String,
    pub raw_ret_type: String,
    pub c_signature: String,
}

#[derive(Debug, Clone)]
pub struct BoundCRaiiWrapper {
    pub struct_name: String,
    pub handle_c_type: String,
    pub ctor_fn: String,
    pub dtor_fn: String,
    pub methods: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BindgenReport {
    pub module_name: String,
    pub functions_bound: usize,
    pub constants_bound: usize,
    pub structs_bound: usize,
    pub raii_wrappers_generated: usize,
    pub link_flags: Vec<String>,
    pub tier0_verified: bool,
    pub constants: Vec<BoundCConst>,
    pub structs: Vec<BoundCStruct>,
    pub raii_wrappers: Vec<BoundCRaiiWrapper>,
    pub functions: Vec<BoundCFunction>,
    /// The name and the reason of everything in the header that is not bound.
    pub skipped: Vec<(String, String)>,
    pub axiom_source: String,
}

/// The type of a value in the program for the type `ty` of C.
fn value_type(ty: &str) -> &str {
    if ty == "f32" { "f64" } else { ty }
}

fn to_pascal_case(raw: &str) -> String {
    let mut out = String::new();
    for seg in raw.split('_') {
        if seg.is_empty() {
            continue;
        }
        let mut chars = seg.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() {
        "CHandle".into()
    } else {
        out
    }
}

/// Resolve compiler/linker flags via `pkg-config --libs <pkg>` (gracefully falling back to `-l<pkg>`).
pub fn resolve_pkg_config(pkg: &str) -> Vec<String> {
    if let Ok(out) = Command::new("pkg-config").args(["--libs", pkg]).output()
        && out.status.success()
    {
        let flags: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
        if !flags.is_empty() {
            return flags;
        }
    }
    vec![format!("-l{pkg}")]
}

/// Bind the declarations of `header_src`, but not those of the files that it includes.
pub fn bindgen_c_header(header_src: &str, module_name: &str) -> Result<BindgenReport, String> {
    bindgen_c_header_with_opts(header_src, module_name, None, None)
}

/// `folder` is where the header is, for its `#include "..."`.
pub fn bindgen_c_header_with_opts(
    header_src: &str,
    module_name: &str,
    pkg_config: Option<&str>,
    folder: Option<&Path>,
) -> Result<BindgenReport, String> {
    bindgen_with_clang_flags(header_src, module_name, pkg_config, folder, &[])
}

pub(crate) fn bindgen_with_clang_flags(
    header_src: &str,
    module_name: &str,
    pkg_config: Option<&str>,
    folder: Option<&Path>,
    clang_flags: &[String],
) -> Result<BindgenReport, String> {
    if !is_valid_ident(module_name) {
        return Err(format!("a module cannot have the name `{module_name}`"));
    }
    let named = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '+') || c == '/';
    if let Some(package) = pkg_config
        && (package.starts_with('-') || !package.chars().all(named))
    {
        return Err(format!("`{package}` is not the name of a package"));
    }
    let header = c_header::read(header_src, folder, pkg_config, clang_flags)?;
    let Header {
        constants,
        structs,
        functions: bound,
        skipped,
        typedefs,
    } = &header;
    let names = structs.iter().map(|s| &s.name);
    let names = names.chain(constants.iter().map(|c| &c.name));
    let names = names.chain(bound.iter().map(|f| &f.name));
    let names: BTreeSet<String> = names.cloned().collect();

    // Pass 3: Auto-detect C create/destroy handle pairs for Zero-Leak RAII `impl Drop` wrappers!
    let ctor_suffixes = ["_open", "_new", "_create", "_init", "_alloc", "open"];
    let ctor_words = ["open", "new", "create", "init", "alloc"];
    let dtor_suffixes = ["_close", "_free", "_destroy", "_release", "_drop", "close"];

    let mut raii_wrappers: Vec<BoundCRaiiWrapper> = Vec::new();
    let mut used_wrapper_names = names;
    let mut used_ctors: BTreeSet<String> = BTreeSet::new();

    for ctor in bound {
        if ctor.ret_ty != "Ptr" {
            continue;
        }
        let Some(handle_key) = c_header::handle_key(&ctor.raw_ret_type, typedefs) else {
            continue;
        };
        let ctor_prefix = ctor_suffixes
            .iter()
            .find_map(|suf| ctor.name.strip_suffix(suf))
            .filter(|p| !p.is_empty());
        // Any other function lends a handle that something else closes.
        let makes_handle =
            ctor_prefix.is_some() || ctor.name.split('_').any(|word| ctor_words.contains(&word));
        if !makes_handle {
            continue;
        }

        // Find matching destructor: takes `Ptr` (matching handle_key) as first param and has a dtor suffix.
        let matching_dtor = bound.iter().find(|cand| {
            if cand.name == ctor.name || cand.params.len() != 1 || cand.params[0].1 != "Ptr" {
                return false;
            }
            let cand_key = cand
                .raw_param_types
                .first()
                .and_then(|t| c_header::handle_key(t, typedefs));
            if cand_key.as_deref() != Some(handle_key.as_str()) {
                return false;
            }
            let dtor_prefix = dtor_suffixes
                .iter()
                .find_map(|suf| cand.name.strip_suffix(suf))
                .filter(|p| !p.is_empty());
            match (ctor_prefix, dtor_prefix) {
                (Some(cp), Some(dp)) if cp == dp => true,
                (_, Some(_)) if handle_key != "void*" => true,
                _ => false,
            }
        });

        let Some(dtor) = matching_dtor else { continue };
        if !used_ctors.insert(ctor.name.clone()) {
            continue;
        }

        let base_label = if handle_key != "void*" {
            to_pascal_case(&handle_key)
        } else if let Some(p) = ctor_prefix {
            format!("{}Handle", to_pascal_case(p))
        } else {
            format!("{}Handle", to_pascal_case(&ctor.name))
        };
        let mut struct_name = base_label.clone();
        let mut n = 2usize;
        while !is_valid_ident(&struct_name) || !used_wrapper_names.insert(struct_name.clone()) {
            struct_name = format!("{base_label}{n}");
            n += 1;
        }

        // Collect all associated methods whose first param is this opaque handle type!
        let mut methods = Vec::new();
        for f in bound {
            if f.name == ctor.name || f.name == dtor.name {
                continue;
            }
            if f.params.first().is_some_and(|(_, t)| t == "Ptr")
                && f.raw_param_types
                    .first()
                    .and_then(|t| c_header::handle_key(t, typedefs))
                    .as_deref()
                    == Some(handle_key.as_str())
            {
                // Keep only methods with clean prefix match when handle_key is generic `void*`
                if handle_key == "void*" {
                    if let Some(cp) = ctor_prefix {
                        if !f.name.starts_with(&format!("{cp}_")) {
                            continue;
                        }
                    } else {
                        continue;
                    }
                }
                methods.push(f.name.clone());
            }
        }

        raii_wrappers.push(BoundCRaiiWrapper {
            struct_name,
            handle_c_type: handle_key,
            ctor_fn: ctor.name.clone(),
            dtor_fn: dtor.name.clone(),
            methods,
        });
    }

    let link_flags = pkg_config.map(resolve_pkg_config).unwrap_or_default();

    // Pass 4: Emit valid, Tier-0-verified Axiom module source!
    let mut ax = String::new();
    ax.push_str(&format!("module {}\n\n", module_name));
    ax.push_str("// Auto-generated by `axiom bindgen` (Production Zero-Trust Safe FFI)\n");
    ax.push_str(
        "// Callers MUST declare `uses { Ffi }`; all non-unit C returns are `Tainted<T>`.\n",
    );
    if !link_flags.is_empty() {
        ax.push_str(&format!(
            "// Link flags (pkg-config): {}\n",
            link_flags.join(" ")
        ));
    }
    for (name, reason) in skipped {
        ax.push_str(&format!("// Not bound: {name}: {reason}\n"));
    }
    ax.push('\n');

    // Emit constants
    if !constants.is_empty() {
        ax.push_str("// --- C Constants (#define & enum) ---\n");
        for c in constants {
            ax.push_str(&format!(
                "pub fn {}() -> {} {{ {} }}\n",
                c.name, c.ty, c.value
            ));
        }
        ax.push('\n');
    }

    // Emit plain value structs
    if !structs.is_empty() {
        ax.push_str("// --- C Value Structs ---\n");
        for s in structs {
            ax.push_str(&format!("pub struct {} {{\n", s.name));
            for (fname, fty) in &s.fields {
                ax.push_str(&format!("    pub {}: {},\n", fname, value_type(fty)));
            }
            ax.push_str("}\n\n");
        }
    }

    // Emit raw `extern fn` bindings
    let fn_by_name: BTreeMap<&str, &BoundCFunction> =
        bound.iter().map(|f| (f.name.as_str(), f)).collect();
    for bf in bound {
        let pstr: Vec<String> = bf
            .params
            .iter()
            .map(|(n, t)| format!("{}: {}", n, t))
            .collect();
        if bf.ret_ty == "unit" {
            ax.push_str(&format!(
                "pub extern fn {}({});\n",
                bf.name,
                pstr.join(", ")
            ));
        } else {
            ax.push_str(&format!(
                "pub extern fn {}({}) -> {};\n",
                bf.name,
                pstr.join(", "),
                bf.ret_ty
            ));
        }
    }

    // Emit Zero-Leak RAII `impl Drop` wrappers!
    if !raii_wrappers.is_empty() {
        ax.push_str("\n// --- Auto-Synthesized Zero-Leak RAII Handle Wrappers (`impl Drop`) ---\n");
        for w in &raii_wrappers {
            let ctor = fn_by_name[w.ctor_fn.as_str()];
            let dtor = fn_by_name[w.dtor_fn.as_str()];
            ax.push_str(&format!(
                "pub struct {} {{\n    raw: Ptr,\n}}\n\n",
                w.struct_name
            ));
            ax.push_str(&format!("impl Drop for {} {{\n", w.struct_name));
            ax.push_str("    fn drop(self) uses { Ffi } {\n");
            if dtor.ret_ty == "unit" {
                ax.push_str(&format!("        {}(self.raw);\n", dtor.name));
            } else {
                ax.push_str(&format!("        let _rc = {}(self.raw);\n", dtor.name));
            }
            ax.push_str("    }\n}\n\n");

            ax.push_str(&format!("impl {} {{\n", w.struct_name));
            let c_params: Vec<String> = ctor
                .params
                .iter()
                .map(|(n, t)| format!("{}: {}", n, value_type(t)))
                .collect();
            let c_args: Vec<String> = ctor.params.iter().map(|(n, _)| n.clone()).collect();
            ax.push_str(&format!(
                "    pub fn open({}) -> {} uses {{ Ffi }} {{\n        new {} {{ raw: sanitize({}({})) }}\n    }}\n",
                c_params.join(", "),
                w.struct_name,
                w.struct_name,
                ctor.name,
                c_args.join(", ")
            ));

            let mut used_mnames: BTreeSet<String> =
                ["open", "drop"].into_iter().map(String::from).collect();
            let prefix_hint = w.handle_c_type.to_ascii_lowercase();
            for m_c_name in &w.methods {
                let mf = fn_by_name[m_c_name.as_str()];
                let short_raw = mf
                    .name
                    .strip_prefix(&format!("{}_", prefix_hint))
                    .or_else(|| {
                        w.ctor_fn
                            .rsplit_once('_')
                            .and_then(|(p, _)| mf.name.strip_prefix(&format!("{p}_")))
                    })
                    .unwrap_or(&mf.name);
                let mut mname = short_raw.to_string();
                if !is_valid_ident(&mname) || !used_mnames.insert(mname.clone()) {
                    mname = mf.name.clone();
                    if !used_mnames.insert(mname.clone()) {
                        continue;
                    }
                }
                let mut mp = vec!["self".to_string()];
                let mut ma = vec!["self.raw".to_string()];
                for (pn, pt) in mf.params.iter().skip(1) {
                    mp.push(format!("{}: {}", pn, value_type(pt)));
                    ma.push(pn.clone());
                }
                if mf.ret_ty == "unit" {
                    ax.push_str(&format!(
                        "    pub fn {}({}) uses {{ Ffi }} {{\n        {}({});\n    }}\n",
                        mname,
                        mp.join(", "),
                        mf.name,
                        ma.join(", ")
                    ));
                } else {
                    ax.push_str(&format!(
                        "    pub fn {}({}) -> Tainted<{}> uses {{ Ffi }} {{\n        {}({})\n    }}\n",
                        mname,
                        mp.join(", "),
                        value_type(&mf.ret_ty),
                        mf.name,
                        ma.join(", ")
                    ));
                }
            }
            ax.push_str("}\n\n");
        }
    }

    let tier0_verified = parse_module(&ax)
        .map(|m| !check_module(&m).has_errors())
        .unwrap_or(false);

    Ok(BindgenReport {
        module_name: module_name.to_string(),
        functions_bound: bound.len(),
        constants_bound: constants.len(),
        structs_bound: structs.len(),
        raii_wrappers_generated: raii_wrappers.len(),
        link_flags,
        tier0_verified,
        constants: header.constants,
        structs: header.structs,
        raii_wrappers,
        functions: header.functions,
        skipped: header.skipped,
        axiom_source: ax,
    })
}

pub fn render_bindgen_json(rep: &BindgenReport) -> String {
    let fns: Vec<String> = rep
        .functions
        .iter()
        .map(|f| {
            let ps: Vec<String> = f
                .params
                .iter()
                .map(|(n, t)| format!("{{\"name\": {}, \"type\": {}}}", json::esc(n), json::esc(t)))
                .collect();
            format!(
                "{{\"name\": {}, \"params\": {}, \"ret_ty\": {}, \"c_signature\": {}}}",
                json::esc(&f.name),
                json::raw_array(&ps),
                json::esc(&f.ret_ty),
                json::esc(&f.c_signature)
            )
        })
        .collect();
    let consts: Vec<String> = rep
        .constants
        .iter()
        .map(|c| {
            format!(
                "{{\"name\": {}, \"value\": {}, \"ty\": {}}}",
                json::esc(&c.name),
                c.value,
                json::esc(&c.ty)
            )
        })
        .collect();
    let wrappers: Vec<String> = rep
        .raii_wrappers
        .iter()
        .map(|w| {
            format!(
                "{{\"struct\": {}, \"handle_c_type\": {}, \"ctor\": {}, \"dtor\": {}, \"methods\": {}}}",
                json::esc(&w.struct_name),
                json::esc(&w.handle_c_type),
                json::esc(&w.ctor_fn),
                json::esc(&w.dtor_fn),
                json::str_array(&w.methods)
            )
        })
        .collect();
    let skipped: Vec<String> = rep
        .skipped
        .iter()
        .map(|(name, reason)| {
            format!(
                "{{\"name\": {}, \"reason\": {}}}",
                json::esc(name),
                json::esc(reason)
            )
        })
        .collect();
    format!(
        "{{\n  \"module\": {},\n  \"functions_bound\": {},\n  \"constants_bound\": {},\n  \"structs_bound\": {},\n  \"raii_wrappers_generated\": {},\n  \"link_flags\": {},\n  \"tier0_verified\": {},\n  \"constants\": {},\n  \"raii_wrappers\": {},\n  \"functions\": {},\n  \"skipped\": {},\n  \"axiom_source\": {}\n}}",
        json::esc(&rep.module_name),
        rep.functions_bound,
        rep.constants_bound,
        rep.structs_bound,
        rep.raii_wrappers_generated,
        json::str_array(&rep.link_flags),
        rep.tier0_verified,
        json::raw_array(&consts),
        json::raw_array(&wrappers),
        json::raw_array(&fns),
        json::raw_array(&skipped),
        json::esc(&rep.axiom_source)
    )
}
