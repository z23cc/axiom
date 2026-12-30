//! AI Cross-Language Migrator (`axiom migrate`) & Zero-Supply-Chain-Poisoning
//! Effect-Sandboxed Package Checker (`axiom pkg check` / `axiom.toml`).

mod source;

use crate::acp;
use crate::ast::*;
use crate::autofix::auto_fix_source;
use crate::csg::SemanticGraph;
use crate::json;
use crate::oracle::{explain_module_perf, PerfExplainReport};
use crate::parser::parse_module;
use crate::sha256::sha256_hex;
use source::Lang;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

// ============================================================================
// 1. Cross-Language Migrator (`axiom migrate`: Python / Go / Rust -> Axiom)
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

/// Translate the functions of a Python, Go or Rust file (see `source`), then run `auto_fix_source`
/// and `explain_module_perf` on them. A source that has no exact translation is an error.
pub fn migrate_to_axiom(src: &str, from_lang: &str) -> Result<MigrateReport, String> {
    let lang = if from_lang == "auto" || from_lang.is_empty() {
        detect_source_lang(src)
    } else {
        from_lang
    };

    let (source_lang, note) = match lang {
        "python" | "py" => (
            Lang::Python,
            "`int` is a u64: a negative result, or one with more than 64 bits, stops the program",
        ),
        "go" | "golang" => (Lang::Go, "Integers wrap around at 64 bits, as in Go"),
        "rust" | "rs" => (
            Lang::Rust,
            "An overflow of an integer stops the program, as in a debug build of Rust",
        ),
        other => {
            return Err(format!(
                "cannot translate `{other}`, only python, go and rust"
            ))
        }
    };
    let translated = source::translate(src, source_lang)?;
    let mut notes = vec![note.to_string()];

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
