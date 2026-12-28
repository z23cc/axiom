//! AI Cross-Language Migrator (`axiom migrate`) & Zero-Supply-Chain-Poisoning
//! Effect-Sandboxed Package Checker (`axiom pkg check` / `axiom.toml`).

use crate::acp;
use crate::ast::*;
use crate::autofix::auto_fix_source;
use crate::csg::SemanticGraph;
use crate::json;
use crate::oracle::{explain_module_perf, PerfExplainReport};
use crate::parser::parse_module;
use crate::sha256::sha256_hex;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

// ============================================================================
// 1. Cross-Language Migrator (`axiom migrate`: Python / Go / Rust / Blood -> Axiom)
// ============================================================================

#[derive(Debug, Clone)]
pub struct MigrateReport {
    pub detected_lang: String,
    pub axiom_source: String,
    pub migration_notes: Vec<String>,
    pub fully_clean: bool,
    pub fully_proven: bool,
    pub perf_report: Option<PerfExplainReport>,
}

pub fn detect_source_lang(src: &str) -> &'static str {
    let trimmed = src.trim();
    if trimmed.contains("def ") && (trimmed.contains("):\n") || trimmed.contains(") ->")) {
        return "python";
    }
    if trimmed.contains("package ") && trimmed.contains("func ") {
        return "go";
    }
    if trimmed.contains("effect ") && trimmed.contains("op ") {
        return "blood";
    }
    if trimmed.contains("fn ")
        && (trimmed.contains("pub fn ") || trimmed.contains("println!(") || trimmed.contains("::"))
    {
        return "rust";
    }
    if trimmed.contains("def ") {
        "python"
    } else if trimmed.contains("func ") {
        "go"
    } else {
        "rust"
    }
}

/// Migrate Python, Go, Rust, or Blood source code directly into verified, optimized Axiom!
/// Runs language-specific AST/syntax translation -> `auto_fix_source` (Tier 0 + Z3 repair) ->
/// `explain_module_perf` (reports O(1)/O(log n)/GPU optimizations immediately unlocked!).
pub fn migrate_to_axiom(src: &str, from_lang: &str) -> Result<MigrateReport, String> {
    let lang = if from_lang == "auto" || from_lang.is_empty() {
        detect_source_lang(src)
    } else {
        from_lang
    };

    let mut notes = Vec::new();
    let translated = match lang {
        "python" | "py" => {
            notes
                .push("Translated Python indentation blocks, types, loops & print -> Axiom".into());
            translate_python_to_axiom(src)
        }
        "go" | "golang" => {
            notes.push("Translated Go `package`/`func`/`:=`/`for`/`fmt.Println` -> Axiom".into());
            translate_go_to_axiom(src)
        }
        "blood" => {
            notes.push(
                "Translated Blood `effect`/`op`/handlers -> zero-cost static Axiom effects".into(),
            );
            translate_rust_or_blood_to_axiom(src)
        }
        _ => {
            notes.push(
                "Translated Rust `pub fn`/`usize`/`println!`/`::` -> zero-lifetime Axiom".into(),
            );
            translate_rust_or_blood_to_axiom(src)
        }
    };

    match auto_fix_source(&translated) {
        Ok(fixed) => {
            notes.extend(fixed.applied_fixes);
            let perf_report = parse_module(&fixed.fixed_source)
                .ok()
                .map(|m| explain_module_perf(&m));
            Ok(MigrateReport {
                detected_lang: lang.to_string(),
                axiom_source: fixed.fixed_source,
                migration_notes: notes,
                fully_clean: fixed.fully_clean,
                fully_proven: fixed.fully_proven,
                perf_report,
            })
        }
        Err(e) => Err(format!(
            "migrated {} source failed Axiom parse ({})\n--- Translated Draft ---\n{}",
            lang, e, translated
        )),
    }
}

fn translate_py_type(raw: &str) -> &'static str {
    match raw.trim() {
        "int" | "u64" => "u64",
        "i64" => "i64",
        "float" | "f64" => "f64",
        "bool" => "bool",
        "str" => "str",
        _ => "u64",
    }
}

fn translate_py_expr(expr: &str) -> String {
    let mut s = expr.trim().to_string();
    // Replace Python integer division `//` -> `/`, booleans, logical ops
    s = s.replace("//", "/");
    s = replace_word_tokens(&s, "True", "true");
    s = replace_word_tokens(&s, "False", "false");
    s = replace_word_tokens(&s, "and", "&&");
    s = replace_word_tokens(&s, "or", "||");
    s = replace_word_tokens(&s, "not", "!");
    s
}

fn replace_word_tokens(src: &str, from: &str, to: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 8);
    let mut i = 0;
    while i < len {
        if bytes[i] == b'"' {
            let st = i;
            i += 1;
            while i < len && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if i < len {
                i += 1;
            }
            out.push_str(&src[st..i]);
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let st = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let w = &src[st..i];
            if w == from {
                out.push_str(to);
            } else {
                out.push_str(w);
            }
            continue;
        }
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn translate_python_to_axiom(src: &str) -> String {
    let mut out = String::from("module migrated_python\n\n");
    let mut indent_stack: Vec<usize> = vec![0];
    let mut fn_locals: BTreeSet<String> = BTreeSet::new();

    for raw_line in src.lines() {
        let stripped = raw_line.trim();
        if stripped.is_empty() {
            continue;
        }
        if let Some(comment) = stripped.strip_prefix('#') {
            out.push_str(&format!("//{}\n", comment));
            continue;
        }

        let indent = raw_line.len() - raw_line.trim_start_matches([' ', '\t']).len();
        while indent_stack.len() > 1 && indent < *indent_stack.last().unwrap() {
            indent_stack.pop();
            let pad = " ".repeat(indent_stack.len().saturating_sub(1) * 4);
            out.push_str(&format!("{}}}\n", pad));
        }

        let pad = " ".repeat(indent_stack.len().saturating_sub(1) * 4);

        // `def name(a: int, b: int) -> int:`
        if let Some(rest) = stripped.strip_prefix("def ") {
            fn_locals.clear();
            let body_hdr = rest.trim_end_matches(':').trim();
            let Some(lp) = body_hdr.find('(') else {
                continue;
            };
            let Some(rp) = body_hdr.rfind(')') else {
                continue;
            };
            let fname = body_hdr[..lp].trim();
            let raw_params = &body_hdr[lp + 1..rp];
            let ret_raw = body_hdr[rp + 1..]
                .trim()
                .strip_prefix("->")
                .map(|r| r.trim())
                .unwrap_or("u64");
            let ret_ty = if ret_raw == "None" {
                ""
            } else {
                translate_py_type(ret_raw)
            };

            let mut params = Vec::new();
            for p in raw_params.split(',') {
                let p = p.trim();
                if p.is_empty() {
                    continue;
                }
                let (pname, pty) = if let Some((n, t)) = p.split_once(':') {
                    (n.trim(), translate_py_type(t))
                } else {
                    (p, "u64")
                };
                fn_locals.insert(pname.to_string());
                params.push(format!("{}: {}", pname, pty));
            }
            if ret_ty.is_empty() {
                out.push_str(&format!("{}fn {}({}) {{\n", pad, fname, params.join(", ")));
            } else {
                out.push_str(&format!(
                    "{}fn {}({}) -> {} {{\n",
                    pad,
                    fname,
                    params.join(", "),
                    ret_ty
                ));
            }
            indent_stack.push(indent + 1);
            continue;
        }

        // `if cond:` / `elif cond:` / `else:`
        if let Some(rest) = stripped.strip_prefix("if ") {
            if let Some(cond) = rest.strip_suffix(':') {
                out.push_str(&format!("{}if {} {{\n", pad, translate_py_expr(cond)));
                indent_stack.push(indent + 1);
                continue;
            }
        }
        if let Some(rest) = stripped.strip_prefix("elif ") {
            if let Some(cond) = rest.strip_suffix(':') {
                out.push_str(&format!("{}else if {} {{\n", pad, translate_py_expr(cond)));
                indent_stack.push(indent + 1);
                continue;
            }
        }
        if stripped == "else:" {
            out.push_str(&format!("{}else {{\n", pad));
            indent_stack.push(indent + 1);
            continue;
        }
        if let Some(rest) = stripped.strip_prefix("while ") {
            if let Some(cond) = rest.strip_suffix(':') {
                out.push_str(&format!("{}while {} {{\n", pad, translate_py_expr(cond)));
                indent_stack.push(indent + 1);
                continue;
            }
        }
        // `for i in range(n):` or `for i in range(a, b):`
        if let Some(rest) = stripped.strip_prefix("for ") {
            if let Some((v, rhs)) = rest.trim_end_matches(':').split_once(" in ") {
                let v = v.trim();
                let rhs = rhs.trim();
                if let Some(inner) = rhs.strip_prefix("range(").and_then(|s| s.strip_suffix(')')) {
                    let parts: Vec<&str> = inner.split(',').map(|s| s.trim()).collect();
                    let (st, en) = if parts.len() == 1 {
                        ("0".to_string(), translate_py_expr(parts[0]))
                    } else {
                        (translate_py_expr(parts[0]), translate_py_expr(parts[1]))
                    };
                    fn_locals.insert(v.to_string());
                    out.push_str(&format!("{}for {} in {}..{} {{\n", pad, v, st, en));
                    indent_stack.push(indent + 1);
                    continue;
                }
            }
        }

        // `return expr`
        if let Some(rest) = stripped.strip_prefix("return ") {
            out.push_str(&format!("{}return {};\n", pad, translate_py_expr(rest)));
            continue;
        }
        if stripped == "return" {
            out.push_str(&format!("{}return;\n", pad));
            continue;
        }
        if let Some(rest) = stripped
            .strip_prefix("print(")
            .and_then(|s| s.strip_suffix(')'))
        {
            out.push_str(&format!(
                "{}Console.print({});\n",
                pad,
                translate_py_expr(rest)
            ));
            continue;
        }

        // Compound assign `x += e` / `x -= e`
        if let Some((lhs, rhs)) = stripped.split_once("+=") {
            out.push_str(&format!(
                "{}{} += {};\n",
                pad,
                lhs.trim(),
                translate_py_expr(rhs)
            ));
            continue;
        }
        if let Some((lhs, rhs)) = stripped.split_once("-=") {
            out.push_str(&format!(
                "{}{} -= {};\n",
                pad,
                lhs.trim(),
                translate_py_expr(rhs)
            ));
            continue;
        }

        // Simple assignment `x = expr` (first time -> `let mut x = expr;`)
        if let Some((lhs, rhs)) = stripped.split_once('=') {
            let l = lhs.trim();
            if !rhs.starts_with('=')
                && !l.ends_with(['!', '<', '>'])
                && !l.is_empty()
                && l.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                if fn_locals.insert(l.to_string()) {
                    out.push_str(&format!(
                        "{}let mut {}: u64 = {};\n",
                        pad,
                        l,
                        translate_py_expr(rhs)
                    ));
                } else {
                    out.push_str(&format!("{}{} = {};\n", pad, l, translate_py_expr(rhs)));
                }
                continue;
            }
        }

        out.push_str(&format!("{}{};\n", pad, translate_py_expr(stripped)));
    }

    while indent_stack.len() > 1 {
        indent_stack.pop();
        let pad = " ".repeat(indent_stack.len().saturating_sub(1) * 4);
        out.push_str(&format!("{}}}\n", pad));
    }
    out
}

fn translate_go_type(raw: &str) -> &'static str {
    match raw.trim() {
        "uint64" | "uint" | "uint32" => "u64",
        "int64" | "int" | "int32" => "i64",
        "float64" | "float32" => "f64",
        "bool" => "bool",
        "string" => "str",
        _ => "u64",
    }
}

fn translate_go_to_axiom(src: &str) -> String {
    let mut out = String::new();
    let mut has_module = false;

    for raw_line in src.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("import ") {
            continue;
        }
        if let Some(pkg) = trimmed.strip_prefix("package ") {
            let name = pkg.trim().trim_end_matches(';');
            out.push_str(&format!("module {}\n\n", name));
            has_module = true;
            continue;
        }
        if !has_module {
            out.push_str("module migrated_go\n\n");
            has_module = true;
        }

        if let Some(rest) = trimmed.strip_prefix("func ") {
            if let (Some(lp), Some(rp)) = (rest.find('('), rest.find(')')) {
                let fname = rest[..lp].trim();
                let raw_params = &rest[lp + 1..rp];
                let after = rest[rp + 1..].trim();
                let (ret_part, brace) = if let Some(b) = after.strip_suffix('{') {
                    (b.trim(), " {")
                } else {
                    (after, "")
                };
                let mut params = Vec::new();
                for p in raw_params.split(',') {
                    let p = p.trim();
                    if p.is_empty() {
                        continue;
                    }
                    let toks: Vec<&str> = p.split_whitespace().collect();
                    if toks.len() >= 2 {
                        params.push(format!("{}: {}", toks[0], translate_go_type(toks[1])));
                    } else {
                        params.push(format!("{}: u64", toks[0]));
                    }
                }
                if ret_part.is_empty() {
                    out.push_str(&format!("fn {}({}){}\n", fname, params.join(", "), brace));
                } else {
                    out.push_str(&format!(
                        "fn {}({}) -> {}{}\n",
                        fname,
                        params.join(", "),
                        translate_go_type(ret_part),
                        brace
                    ));
                }
                continue;
            }
        }

        let mut line = trimmed.to_string();
        if line.contains("fmt.Println(") {
            line = line.replace("fmt.Println(", "Console.print(");
        }
        if let Some(rest) = line.strip_prefix("for ") {
            if let Some(inner) = rest.strip_suffix('{').map(str::trim) {
                if inner.contains(';') {
                    // 3-clause Go loop: `for i := start; i < end; i++ {` -> `for i in start..end {`
                    let parts: Vec<&str> = inner.split(';').map(str::trim).collect();
                    if parts.len() == 3 {
                        if let Some((iv, init_val)) = parts[0].split_once(":=") {
                            let iv = iv.trim();
                            let start_expr = init_val.trim();
                            if let Some((cl, cr)) = parts[1].split_once('<') {
                                if cl.trim() == iv
                                    && (parts[2] == format!("{}++", iv)
                                        || parts[2] == format!("{} += 1", iv))
                                {
                                    out.push_str(&format!(
                                        "    for {} in {}..{} {{\n",
                                        iv,
                                        start_expr,
                                        cr.trim()
                                    ));
                                    continue;
                                }
                            }
                        }
                    }
                } else {
                    out.push_str(&format!("    while {} {{\n", inner));
                    continue;
                }
            }
        }
        if let Some((lhs, rhs)) = line.split_once(":=") {
            let l = lhs.trim();
            let r = rhs.trim().trim_end_matches(';');
            out.push_str(&format!("    let mut {} = {};\n", l, r));
            continue;
        }
        if line == "}" || line == "{" || line.ends_with('{') || line.starts_with("//") {
            out.push_str(&format!("{}\n", line));
        } else if line.ends_with(';') {
            out.push_str(&format!("    {}\n", line));
        } else {
            out.push_str(&format!("    {};\n", line));
        }
    }
    out
}

fn translate_rust_or_blood_to_axiom(src: &str) -> String {
    let mut out = String::new();
    let has_mod = src.lines().any(|l| l.trim().starts_with("module "));
    if !has_mod {
        out.push_str("module migrated_code\n\n");
    }
    for raw_line in src.lines() {
        let mut line = raw_line.to_string();
        if line.trim().starts_with("pub fn ") {
            line = line.replacen("pub fn ", "fn ", 1);
        }
        if line.trim().starts_with("pub struct ") {
            line = line.replacen("pub struct ", "struct ", 1);
        }
        if line.trim().starts_with("pub enum ") {
            line = line.replacen("pub enum ", "enum ", 1);
        }
        line = replace_word_tokens(&line, "usize", "u64");
        line = replace_word_tokens(&line, "i32", "i64");
        line = replace_word_tokens(&line, "u32", "u64");
        line = line.replace("println!(", "Console.print(");
        out.push_str(&line);
        out.push('\n');
    }
    out
}

pub fn render_migrate_json(rep: &MigrateReport) -> String {
    let opt_summary = rep
        .perf_report
        .as_ref()
        .map(|p| {
            format!(
                "{{\"closed_form_loops\": {}, \"matrix_fast_pow\": {}, \"auto_memoized\": {}, \"fast_arm64_eligible\": {}}}",
                p.opt_stats.closed_form_loops_synthesized,
                p.opt_stats.matrix_fast_pow_synthesized,
                p.opt_stats.auto_memoized_fns,
                p.fast_arm64_module_eligible
            )
        })
        .unwrap_or_else(|| "null".to_string());
    format!(
        "{{\n  \"detected_lang\": {},\n  \"fully_clean\": {},\n  \"fully_proven\": {},\n  \"migration_notes\": {},\n  \"optimizations\": {},\n  \"axiom_source\": {}\n}}",
        json::esc(&rep.detected_lang),
        rep.fully_clean,
        rep.fully_proven,
        json::str_array(&rep.migration_notes),
        opt_summary,
        json::esc(&rep.axiom_source)
    )
}

// ============================================================================
// 2. Zero-Supply-Chain-Poisoning Effect-Sandboxed Package Checker (`axiom.toml`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct PkgViolation {
    pub code: String,
    pub package: String,
    pub symbol: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct PackageAuditReport {
    pub package_name: String,
    pub files_checked: usize,
    pub deps_checked: usize,
    pub allowed_capabilities: Vec<String>,
    pub denied_capabilities: Vec<String>,
    pub package_csg_hash: String,
    pub passed: bool,
    pub violations: Vec<PkgViolation>,
}

#[derive(Debug, Default)]
struct ParsedManifest {
    name: String,
    allow_caps: Vec<String>,
    deny_caps: Vec<String>,
    deps: Vec<(String, String, Option<String>)>, // (dep_name, rel_path, expected_csg_hash)
}

fn parse_toml_string_list(val: &str) -> Vec<String> {
    let trimmed = val.trim().trim_start_matches('[').trim_end_matches(']');
    trimmed
        .split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_axiom_toml(src: &str) -> ParsedManifest {
    let mut m = ParsedManifest {
        name: "unnamed".into(),
        ..Default::default()
    };
    let mut section = String::new();
    for raw in src.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match section.as_str() {
            "package" => {
                if key == "name" {
                    m.name = val.trim_matches('"').to_string();
                }
            }
            "capabilities" => {
                if key == "allow" {
                    m.allow_caps = parse_toml_string_list(val);
                } else if key == "deny" {
                    m.deny_caps = parse_toml_string_list(val);
                }
            }
            "dependencies" => {
                // Supports `math_lib = { path = "deps/math_lib", csg_hash = "#..." }`
                let inner = val.trim_start_matches('{').trim_end_matches('}');
                let mut dep_path = String::new();
                let mut dep_hash = None;
                for part in inner.split(',') {
                    if let Some((pk, pv)) = part.split_once('=') {
                        let pk = pk.trim();
                        let pv = pv.trim().trim_matches('"').to_string();
                        if pk == "path" {
                            dep_path = pv;
                        } else if pk == "csg_hash" {
                            dep_hash = Some(pv);
                        }
                    }
                }
                if !dep_path.is_empty() {
                    m.deps.push((key.to_string(), dep_path, dep_hash));
                }
            }
            _ => {}
        }
    }
    m
}

fn collect_pkg_ax_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for ent in entries.flatten() {
        let p = ent.path();
        let ns = ent.file_name().to_string_lossy().to_string();
        if ns.starts_with('.') || ns == "deps" || ns == "target" {
            continue;
        }
        if p.is_dir() {
            dirs.push(p);
        } else if p.extension().and_then(|s| s.to_str()) == Some("ax") {
            files.push(p);
        }
    }
    files.sort();
    dirs.sort();
    out.extend(files);
    for d in dirs {
        collect_pkg_ax_files(&d, out);
    }
}

fn compute_dir_csg_hash(files: &[PathBuf]) -> Result<(String, Vec<(String, Module)>), String> {
    let mut modules = Vec::new();
    let mut hash_input = String::new();
    for fp in files {
        let src = fs::read_to_string(fp)
            .map_err(|e| format!("failed reading `{}`: {}", fp.display(), e))?;
        let m = parse_module(&src)
            .map_err(|e| format!("parse error in `{}`: {}", fp.display(), e.message))?;
        let csg = SemanticGraph::build(&m);
        for (sym, node) in &csg.nodes {
            hash_input.push_str(sym);
            hash_input.push(':');
            hash_input.push_str(&node.hash);
            hash_input.push('\n');
        }
        modules.push((fp.display().to_string(), m));
    }
    let digest = format!("#{}", &sha256_hex(hash_input.as_bytes())[..12]);
    Ok((digest, modules))
}

fn audit_modules_against_caps(
    pkg_name: &str,
    modules: &[(String, Module)],
    allow_caps: &[String],
    deny_caps: &[String],
    violations: &mut Vec<PkgViolation>,
) {
    let allow_set: BTreeSet<&str> = allow_caps.iter().map(|s| s.as_str()).collect();
    let deny_set: BTreeSet<&str> = deny_caps.iter().map(|s| s.as_str()).collect();

    for (_, m) in modules {
        let rep = acp::analyze_module(m);
        for diag in &rep.tier0.diagnostics {
            violations.push(PkgViolation {
                code: diag.code.clone(),
                package: pkg_name.to_string(),
                symbol: diag.symbol.clone(),
                message: diag.message.clone(),
            });
        }
        for item in &m.items {
            match item {
                Item::ExternFn(ef) => {
                    let ffi_blocked = deny_set.contains("Ffi")
                        || (!allow_set.is_empty() && !allow_set.contains("Ffi"));
                    if ffi_blocked {
                        violations.push(PkgViolation {
                            code: "CAPABILITY_SANDBOX_VIOLATION".into(),
                            package: pkg_name.to_string(),
                            symbol: ef.name.clone(),
                            message: format!(
                                "package `{}` declares `extern fn {}` but capability `Ffi` is forbidden by axiom.toml sandbox",
                                pkg_name, ef.name
                            ),
                        });
                    }
                }
                Item::Fn(f) => {
                    let mut declared_tables: BTreeSet<&str> = BTreeSet::new();
                    for it in &m.items {
                        if let Item::Table(t) = it {
                            declared_tables.insert(&t.name);
                        }
                    }
                    for eff in &f.uses {
                        if declared_tables.contains(eff.as_str()) {
                            continue;
                        }
                        let denied = deny_set.contains(eff.as_str())
                            || (!allow_set.is_empty() && !allow_set.contains(eff.as_str()));
                        if denied {
                            violations.push(PkgViolation {
                                code: "CAPABILITY_SANDBOX_VIOLATION".into(),
                                package: pkg_name.to_string(),
                                symbol: f.name.clone(),
                                message: format!(
                                    "package `{}` function `{}` requests unauthorized capability `{}` (blocked by axiom.toml sandbox!)",
                                    pkg_name, f.name, eff
                                ),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Audit a package directory with `axiom.toml`: verifies Tier 0 safety, enforces capability
/// allow/deny sandboxing across root & dependencies, and validates CSG content hashes!
pub fn verify_package_manifest(dir: &Path) -> Result<PackageAuditReport, String> {
    let manifest_path = dir.join("axiom.toml");
    let toml_src = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("failed reading `{}`: {}", manifest_path.display(), e))?;
    let manifest = parse_axiom_toml(&toml_src);

    let mut root_files = Vec::new();
    collect_pkg_ax_files(dir, &mut root_files);
    let (pkg_hash, root_mods) = compute_dir_csg_hash(&root_files)?;

    let mut violations = Vec::new();
    audit_modules_against_caps(
        &manifest.name,
        &root_mods,
        &manifest.allow_caps,
        &manifest.deny_caps,
        &mut violations,
    );

    let mut total_files = root_files.len();
    for (dep_name, dep_rel, expected_hash) in &manifest.deps {
        let dep_dir = dir.join(dep_rel);
        let mut dep_files = Vec::new();
        collect_pkg_ax_files(&dep_dir, &mut dep_files);
        let (actual_hash, dep_mods) = compute_dir_csg_hash(&dep_files)?;
        total_files += dep_files.len();

        if let Some(exp) = expected_hash {
            if exp != &actual_hash {
                violations.push(PkgViolation {
                    code: "CSG_HASH_MISMATCH".into(),
                    package: dep_name.clone(),
                    symbol: dep_name.clone(),
                    message: format!(
                        "dependency `{}` CSG hash tampered: expected {}, computed {}",
                        dep_name, exp, actual_hash
                    ),
                });
            }
        }

        // Dependencies inherit root package's capability sandbox (or their own stricter axiom.toml!)
        let dep_manifest_path = dep_dir.join("axiom.toml");
        let (dep_allow, dep_deny) = if let Ok(ds) = fs::read_to_string(&dep_manifest_path) {
            let dm = parse_axiom_toml(&ds);
            let mut merged_deny = manifest.deny_caps.clone();
            merged_deny.extend(dm.deny_caps);
            let eff_allow = if dm.allow_caps.is_empty() {
                manifest.allow_caps.clone()
            } else {
                dm.allow_caps
            };
            (eff_allow, merged_deny)
        } else {
            (manifest.allow_caps.clone(), manifest.deny_caps.clone())
        };
        audit_modules_against_caps(dep_name, &dep_mods, &dep_allow, &dep_deny, &mut violations);
    }

    let passed = violations.is_empty();
    Ok(PackageAuditReport {
        package_name: manifest.name,
        files_checked: total_files,
        deps_checked: manifest.deps.len(),
        allowed_capabilities: manifest.allow_caps,
        denied_capabilities: manifest.deny_caps,
        package_csg_hash: pkg_hash,
        passed,
        violations,
    })
}

pub fn render_pkg_audit_json(rep: &PackageAuditReport) -> String {
    let mut vs = Vec::new();
    for v in &rep.violations {
        vs.push(format!(
            "    {{\"code\": {}, \"package\": {}, \"symbol\": {}, \"message\": {}}}",
            json::esc(&v.code),
            json::esc(&v.package),
            json::esc(&v.symbol),
            json::esc(&v.message)
        ));
    }
    format!(
        "{{\n  \"package\": {},\n  \"csg_hash\": {},\n  \"files_checked\": {},\n  \"deps_checked\": {},\n  \"passed\": {},\n  \"violations\": [\n{}\n  ]\n}}",
        json::esc(&rep.package_name),
        json::esc(&rep.package_csg_hash),
        rep.files_checked,
        rep.deps_checked,
        rep.passed,
        vs.join(",\n")
    )
}
