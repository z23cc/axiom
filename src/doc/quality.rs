//! Public API documentation quality and differences from a previous DocIR export.
use super::{Index, Source, Symbol, diagnostics::Entry};
use serde::Serialize;

mod drift;
mod lint;

pub const SCHEMA: &str = "axiom.doc.quality.v1";

// Match HTML coverage. An impl groups methods and its anchor depends on their order.
fn public_api(index: &Index) -> impl Iterator<Item = &Symbol> {
    index
        .symbols
        .iter()
        .filter(|s| s.visibility == "public" && s.kind != "impl")
}

#[derive(Debug, Default, Serialize)]
pub struct Coverage {
    pub total: usize,
    pub documented: usize,
    pub callable: usize,
    pub with_examples: usize,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub code: &'static str,
    pub path: String,
    pub source: Source,
    pub message: String,
    pub fix: &'static str,
}

impl Finding {
    fn new(symbol: &Symbol, entry: Entry, detail: Option<String>) -> Self {
        Self {
            code: entry.id,
            path: symbol.path.clone(),
            source: symbol.source.clone(),
            message: detail.unwrap_or_else(|| entry.summary.into()),
            fix: entry.fix,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub action: &'static str,
    pub coverage: Coverage,
    pub findings: Vec<Finding>,
}

impl Report {
    pub fn fails(&self) -> bool {
        self.action != "coverage" && !self.findings.is_empty()
    }
}

pub fn inspect(index: &Index, action: &str, baseline: Option<&Index>) -> Result<Report, String> {
    let (coverage, lints) = lint::inspect(index);
    let (action, mut findings) = match (action, baseline) {
        ("coverage", None) => ("coverage", lints),
        ("check", None) => ("check", lints),
        ("drift", Some(old)) => ("drift", drift::compare(index, old)?),
        _ => return Err("only doc drift requires a baseline".into()),
    };
    findings.sort_by(|a, b| {
        (
            &a.source.file,
            a.source.line,
            a.source.column,
            &a.path,
            a.code,
        )
            .cmp(&(
                &b.source.file,
                b.source.line,
                b.source.column,
                &b.path,
                b.code,
            ))
    });
    Ok(Report {
        schema: SCHEMA,
        action,
        coverage,
        findings,
    })
}
