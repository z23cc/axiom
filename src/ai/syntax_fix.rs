//! `axiom fix --syntax`: replaces old spellings by new ones, and nothing else. It proves nothing
//! and changes no contract. See `frontend::parser::spellings` for the rules.

use crate::ast::Span;
use crate::fmt;
use crate::frontend::workspace::walk;
use crate::parser::{self, ParseError, Spelling, parse_with_spellings, syntax_fix};
use crate::rewrite::{Edits, SourceChange, keeps_comments, write_respelled};
use embedded::{Code, Decoded, here_documents, is_program, rust_strings};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

mod embedded;

#[derive(Debug, Default)]
pub struct Respelled {
    pub text: String,
    /// How many edits each rule made.
    pub applied: BTreeMap<&'static str, usize>,
    /// The old spellings that stay, to be changed by hand. Every place is one in `text`.
    pub left: Vec<Spelling>,
    /// What looks like a program in `text` and does not parse.
    pub unread: Vec<ParseError>,
}

/// The code of an edit that makes a text parse.
const REPAIR: &str = "PARSE_ERROR";

/// The module `src` with every new spelling that has the same syntax tree. An error if the text has
/// a mistake that no fix is known for.
pub fn respell(src: &str) -> Result<Respelled, ParseError> {
    let mut text = src.to_string();
    let mut repairs = 0;
    while let Err(e) = parse_with_spellings(&text) {
        // Each of these fixes moves the error on. The limit is for a mistake in one of them.
        let fix = syntax_fix(&text, &e).filter(|_| repairs < src.len());
        let fix = fix.ok_or(e)?;
        text.replace_range(fix.span.start..fix.span.end, &fix.replacement);
        repairs += 1;
    }
    let mut readings = Decoded::readings(&text, Code::Plain);
    let mut done = respell_code(&text, readings.remove(0))?;
    if repairs > 0 {
        done.applied.insert(REPAIR, repairs);
    }
    Ok(done)
}

/// A Rust source with new spellings in the programs of its string literals. A literal that is no
/// program or does not parse stays: a test can show a mistake.
pub fn respell_rust(src: &str) -> Respelled {
    respell_parts(src, rust_strings(src))
}

/// A shell script with new spellings in the programs of its here-documents.
pub fn respell_shell(src: &str) -> Respelled {
    respell_parts(src, here_documents(src))
}

fn respell_parts(src: &str, parts: Vec<(Range<usize>, Code)>) -> Respelled {
    let mut all = Respelled::default();
    // The places in the new text. Only their offsets count until the text is complete.
    let (mut left, mut unread) = (Vec::new(), Vec::new());
    let mut at = 0;
    for (range, code) in parts {
        all.text += &src[at..range.start];
        let base = all.text.len();
        let raw = &src[range.clone()];
        at = range.end;
        let mut error = None;
        let mut done = None;
        for reading in Decoded::readings(raw, code) {
            if !is_program(&reading.text) {
                continue;
            }
            match respell_code(raw, reading) {
                Ok(part) => {
                    done = Some(part);
                    break;
                }
                // The last reading is the most likely one.
                Err(e) => error = Some(e),
            }
        }
        let Some(part) = done else {
            all.text += raw;
            unread.extend(error.map(|e| (base + e.span.start, e)));
            continue;
        };
        all.text += &part.text;
        for (code, count) in part.applied {
            *all.applied.entry(code).or_insert(0) += count;
        }
        left.extend(part.left.into_iter().map(|s| (base + s.span.start, s)));
    }
    all.text += &src[at..];
    let lines = Lines::of(&all.text);
    all.left = left
        .into_iter()
        .map(|(at, s)| Spelling {
            span: lines.span(at..at + s.span.end - s.span.start),
            fix: None,
            ..s
        })
        .collect();
    all.unread = unread
        .into_iter()
        .map(|(at, e)| ParseError {
            span: lines.span(at..at),
            ..e
        })
        .collect();
    all
}

struct Lines<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    fn of(text: &'a str) -> Self {
        let ends = text.match_indices('\n').map(|(at, _)| at + 1);
        Self {
            text,
            starts: std::iter::once(0).chain(ends).collect(),
        }
    }

    fn span(&self, range: Range<usize>) -> Span {
        let line = self.starts.partition_point(|at| *at <= range.start);
        Span {
            line,
            col: self.text[self.starts[line - 1]..range.start]
                .chars()
                .count()
                + 1,
            start: range.start,
            end: range.end,
        }
    }
}

/// One round of fixes: the rule and the edits of the source for each.
type Fixes = Vec<(&'static str, parser::Edits)>;

/// The program `raw`, which `reading` decodes. The places of the result are offsets in its text.
fn respell_code(raw: &str, mut reading: Decoded) -> Result<Respelled, ParseError> {
    let mut text = raw.to_string();
    let mut applied = BTreeMap::new();
    let parsed = parse_with_spellings(&reading.text).map_err(|mut e| {
        if reading.is_embedded() {
            e.span.start = reading.place(e.span.start);
        }
        e
    });
    let (mut module, mut spellings) = parsed?;
    loop {
        let wanted = apart(&spellings, &reading);
        let edit = |text: &str, fixes: &[(&str, parser::Edits)]| {
            let edits = fixes.iter().flat_map(|(_, edits)| edits.clone());
            let new = Edits::apply_ranges(text, edits.collect()).ok()?;
            let read = reading.again(&new)?;
            let (parsed, spellings) = parse_with_spellings(&read.text).ok()?;
            let same = fmt::same_program(&module, &parsed)
                && keeps_comments(&reading.text, &read.text).is_ok();
            same.then_some((new, read, parsed, spellings))
        };
        let mut next = None;
        if wanted.is_empty() {
            break;
        } else if let Some(new) = edit(&text, &wanted) {
            text.clone_from(&new.0);
            next = Some(new);
            for (code, _) in &wanted {
                *applied.entry(*code).or_insert(0) += 1;
            }
        } else {
            // From the end, so that the places of the other edits stay right.
            for fix in wanted.iter().rev() {
                if let Some(new) = edit(&text, std::slice::from_ref(fix)) {
                    text.clone_from(&new.0);
                    next = Some(new);
                    *applied.entry(fix.0).or_insert(0) += 1;
                }
            }
        }
        let Some((_, read, parsed, found)) = next else {
            break;
        };
        (reading, module, spellings) = (read, parsed, found);
    }
    if reading.is_embedded() {
        for s in &mut spellings {
            let end = reading.place(s.span.end);
            s.span.start = reading.place(s.span.start);
            s.span.end = end.max(s.span.start);
        }
    }
    Ok(Respelled {
        text,
        applied,
        left: spellings,
        unread: Vec::new(),
    })
}

/// Fixes that do not overlap. An inner one goes before the one around it, which the next round
/// makes again from the new text.
fn apart(spellings: &[Spelling], reading: &Decoded) -> Fixes {
    let mut fixes: Vec<_> = spellings
        .iter()
        .filter(|s| !s.edits.is_empty() && !reading.meets_hole(&(s.span.start..s.span.end)))
        .collect();
    fixes.sort_by_key(|s| (s.span.end, std::cmp::Reverse(s.span.start)));
    let mut end = 0;
    fixes.retain(|s| {
        let free = s.span.start >= end;
        if free {
            end = s.span.end;
        }
        free
    });
    let edits = |s: &&Spelling| {
        let edits = s
            .edits
            .iter()
            .map(|(range, text)| reading.edit(range, text));
        Some((s.code, edits.collect::<Option<Vec<_>>>()?))
    };
    fixes.iter().filter_map(edits).collect()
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

/// Runs `axiom fix --syntax` for a file, or for each Axiom, Rust and shell source below a folder.
/// Returns the report and whether nothing is left to do by hand.
pub(crate) fn run(path: &Path, write: bool, json: bool) -> Result<(String, bool), String> {
    let mut outcomes = Vec::new();
    for path in sources(path)? {
        let old = std::fs::read_to_string(&path)
            .map_err(|e| format!("error reading '{}': {e}", path.display()))?;
        let result = match path.extension().and_then(|e| e.to_str()) {
            Some("rs") => Ok(respell_rust(&old)),
            Some("sh") => Ok(respell_shell(&old)),
            _ => respell(&old),
        };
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
    let done = |o: &Outcome| {
        let result = o.result.as_ref();
        result.is_ok_and(|r| r.left.is_empty() && r.unread.is_empty())
    };
    let done = outcomes.iter().all(done);
    let report = if json {
        render_json(&outcomes, write, done)
    } else {
        render_human(&outcomes, write)
    };
    Ok((report, done))
}

fn sources(root: &Path) -> Result<Vec<PathBuf>, String> {
    if !root.is_dir() {
        return Ok(vec![root.into()]);
    }
    let mut files = Vec::new();
    walk(root, |entry| {
        let name = entry.file_name();
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            return false;
        };
        let source = path
            .extension()
            .is_some_and(|e| e == "ax" || e == "rs" || e == "sh");
        if kind.is_file() && source {
            files.push(path);
        }
        kind.is_dir() && name != "target" && !name.as_encoded_bytes().starts_with(b".")
    })?;
    files.sort();
    Ok(files)
}

fn render_json(outcomes: &[Outcome], written: bool, done: bool) -> String {
    let error = |e: &ParseError| {
        let Span { line, col, .. } = e.span;
        json!({"line": line, "col": col, "message": e.message})
    };
    let files = outcomes.iter().map(|o| {
        let path = o.path.display().to_string();
        match &o.result {
            Ok(r) => json!({
                "file": path,
                "changed": r.text != o.old,
                "applied": r.applied,
                "left": r.left.iter().map(|s| warning_json(&path, s)).collect::<Vec<_>>(),
                "unread": r.unread.iter().map(error).collect::<Vec<_>>(),
                "fixed_source": r.text,
            }),
            Err(e) => json!({"file": path, "error": error(e)}),
        }
    });
    let files: Vec<Value> = files.collect();
    format!(
        "{}\n",
        json!({"complete": done, "written": written, "files": files})
    )
}

fn unread_place(file: &str, e: &ParseError) -> String {
    let Span { line, col, .. } = e.span;
    format!("  ✗ {file}:{line}:{col}: {}\n", e.message)
}

fn render_human(outcomes: &[Outcome], written: bool) -> String {
    let mut applied = BTreeMap::new();
    let mut changed = 0;
    let (mut by_hand, mut unread) = (String::new(), String::new());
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
                for e in &r.unread {
                    unread += &unread_place(&path, e);
                }
            }
            Err(e) => unread += &unread_place(&path, e),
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
    if !unread.is_empty() {
        out += &format!("\n[Not changed, does not parse]\n{unread}");
    }
    if !written && changed > 0 {
        out += "(pass `--write` to change the files)\n";
    }
    out
}
