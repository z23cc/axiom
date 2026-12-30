//! AI Cross-Language Migrator (`axiom migrate`).

mod source;

pub use super::package::{
    render_pkg_audit_json, verify_package_manifest, PackageAuditReport, PkgViolation,
};
use crate::autofix::auto_fix_source;
use crate::json;
use crate::oracle::{explain_module_perf, PerfExplainReport};
use crate::parser::parse_module;
use source::Lang;
use std::collections::BTreeSet;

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
