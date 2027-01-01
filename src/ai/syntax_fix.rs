//! `axiom fix --syntax`: replaces old spellings by new ones, and nothing else. It proves nothing
//! and changes no contract. See `frontend::parser::spellings` for the rules.

use crate::ast::Span;
use crate::fmt;
use crate::parser::{ParseError, QuickFix, Spelling, parse_with_spellings, syntax_fix};
use crate::rewrite::{Edits, SourceChange, files_that_can_call, write_respelled};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct Respelled {
    pub text: String,
    /// How many edits each rule made.
    pub applied: BTreeMap<&'static str, usize>,
    /// The old spellings that stay in `text`, to be changed by hand.
    pub left: Vec<Spelling>,
}

/// The code of an edit that makes a text parse.
const REPAIR: &str = "PARSE_ERROR";

/// `src` with every new spelling that has the same syntax tree. An error if the text has a mistake
/// that no fix is known for.
pub fn respell(src: &str) -> Result<Respelled, ParseError> {
    let mut text = src.to_string();
    let mut applied = BTreeMap::new();
    let (mut module, mut spellings) = loop {
        match parse_with_spellings(&text) {
            Ok(parsed) => break parsed,
            Err(e) => {
                // Each of these fixes moves the error on. The limit is for a mistake in one of them.
                let repairs = applied.entry(REPAIR).or_insert(0);
                let fix = syntax_fix(&text, &e).filter(|_| *repairs < src.len());
                let fix = fix.ok_or(e)?;
                text.replace_range(fix.span.start..fix.span.end, &fix.replacement);
                *repairs += 1;
            }
        }
    };
    loop {
        let wanted = apart(&spellings);
        if wanted.is_empty() {
            break;
        }
        let accepted = |text: &str| {
            let (new, spellings) = parse_with_spellings(text).ok()?;
            fmt::same_program(&module, &new).then_some((new, spellings))
        };
        let edit = |text: &str, fixes: &[(&'static str, &QuickFix)]| {
            let edits = fixes
                .iter()
                .map(|(_, f)| (f.span.start..f.span.end, f.replacement.clone()));
            Edits::apply_ranges(text, edits.collect()).ok()
        };
        let all = edit(&text, &wanted).and_then(|new| Some((accepted(&new)?, new)));
        let parsed = if let Some((parsed, new)) = all {
            text = new;
            for (code, _) in &wanted {
                *applied.entry(*code).or_insert(0) += 1;
            }
            parsed
        } else {
            // From the end, so that the places of the other edits stay right.
            let mut last = None;
            for fix in wanted.iter().rev() {
                if let Some(new) = edit(&text, std::slice::from_ref(fix))
                    && let Some(parsed) = accepted(&new)
                {
                    text = new;
                    last = Some(parsed);
                    *applied.entry(fix.0).or_insert(0) += 1;
                }
            }
            let Some(parsed) = last else { break };
            parsed
        };
        (module, spellings) = parsed;
    }
    Ok(Respelled {
        text,
        applied,
        left: spellings,
    })
}

/// Fixes that do not overlap. An inner one goes before the one around it, which the next round
/// makes again from the new text.
fn apart(spellings: &[Spelling]) -> Vec<(&'static str, &QuickFix)> {
    let mut fixes: Vec<_> = spellings
        .iter()
        .filter_map(|s| Some((s.code, s.fix.as_ref()?)))
        .collect();
    fixes.sort_by_key(|(_, f)| (f.span.end, std::cmp::Reverse(f.span.start)));
    let mut end = 0;
    fixes.retain(|(_, f)| {
        let free = f.span.start >= end;
        if free {
            end = f.span.end;
        }
        free
    });
    fixes
}

/// An old spelling in the shape of a diagnostic.
fn warning_json(file: &str, s: &Spelling) -> Value {
    let mut warning = json!({
        "code": s.code, "severity": "WARNING", "file": file,
        "line": s.span.line, "col": s.span.col, "message": s.message,
    });
    if let Some(fix) = &s.fix {
        warning["quick_fix"] = fix.json();
    }
    warning
}

/// Adds `syntax_warnings` to a report if there are old spellings.
pub(crate) fn append_warnings(mut report: String, found: &[(String, Spelling)]) -> String {
    if !found.is_empty() {
        let warnings = found.iter().map(|(file, s)| warning_json(file, s));
        let warnings = Value::from(warnings.collect::<Vec<_>>());
        report.truncate(report.rfind('}').expect("report is a JSON object"));
        report += &format!(",\"syntax_warnings\":{warnings}}}");
    }
    report
}

pub(crate) fn warnings(found: &[(String, Spelling)]) -> String {
    const SHOWN: usize = 20;
    if found.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "\n[Old Syntax: {} place(s), `axiom fix --syntax` changes them]\n",
        found.len()
    );
    for (file, s) in found.iter().take(SHOWN) {
        out += &describe(file, s);
    }
    if found.len() > SHOWN {
        out += &format!("  ... and {} more\n", found.len() - SHOWN);
    }
    out
}

fn describe(file: &str, s: &Spelling) -> String {
    let Span { line, col, .. } = s.span;
    format!("  ! [{}] {file}:{line}:{col}: {}\n", s.code, s.message)
}

/// What `axiom fix --syntax` did with one file.
struct Outcome {
    path: PathBuf,
    old: String,
    result: Result<Respelled, ParseError>,
}

/// Runs `axiom fix --syntax` for a file or for each source file below a folder. Returns the report
/// and whether nothing is left to do by hand.
pub(crate) fn run(path: &Path, write: bool, json: bool) -> Result<(String, bool), String> {
    let mut outcomes = Vec::new();
    for path in files_that_can_call(path)? {
        let old = std::fs::read_to_string(&path)
            .map_err(|e| format!("error reading '{}': {e}", path.display()))?;
        let result = respell(&old);
        outcomes.push(Outcome { path, old, result });
    }
    if write {
        let changes: Vec<_> = outcomes
            .iter()
            .filter_map(|o| {
                let new = &o.result.as_ref().ok()?.text;
                let (path, old) = (o.path.as_path(), o.old.as_str());
                Some(SourceChange { path, old, new })
            })
            .collect();
        write_respelled(&changes)?;
    }
    let done = outcomes
        .iter()
        .all(|o| o.result.as_ref().is_ok_and(|r| r.left.is_empty()));
    let report = if json {
        render_json(&outcomes, write, done)
    } else {
        render_human(&outcomes, write)
    };
    Ok((report, done))
}

fn render_json(outcomes: &[Outcome], written: bool, done: bool) -> String {
    let files = outcomes.iter().map(|o| {
        let path = o.path.display().to_string();
        match &o.result {
            Ok(r) => json!({
                "file": path,
                "changed": r.text != o.old,
                "applied": r.applied,
                "left": r.left.iter().map(|s| warning_json(&path, s)).collect::<Vec<_>>(),
                "fixed_source": r.text,
            }),
            Err(e) => json!({
                "file": path,
                "error": {"line": e.span.line, "col": e.span.col, "message": e.message},
            }),
        }
    });
    let files: Vec<Value> = files.collect();
    format!(
        "{}\n",
        json!({"complete": done, "written": written, "files": files})
    )
}

fn render_human(outcomes: &[Outcome], written: bool) -> String {
    let mut applied = BTreeMap::new();
    let mut changed = 0;
    let mut by_hand = String::new();
    for o in outcomes {
        let path = o.path.display().to_string();
        match &o.result {
            Ok(r) => {
                changed += usize::from(r.text != o.old);
                for (code, count) in &r.applied {
                    *applied.entry(*code).or_insert(0) += count;
                }
                for s in &r.left {
                    by_hand += &describe(&path, s);
                }
            }
            Err(e) => {
                let Span { line, col, .. } = e.span;
                by_hand += &format!("  ✗ {path}:{line}:{col}: {}\n", e.message);
            }
        }
    }
    let total: usize = applied.values().sum();
    let mut out = format!(
        "=== Axiom Syntax Fix: {total} edit(s) in {changed} of {} file(s) ===\n",
        outcomes.len()
    );
    for (code, count) in applied {
        out += &format!("  {count:>6}  {code}\n");
    }
    if !by_hand.is_empty() {
        out += &format!("\n[To change by hand]\n{by_hand}");
    }
    if !written && changed > 0 {
        out += "(pass `--write` to change the files)\n";
    }
    out
}
