//! `axiom fix --syntax`: replaces old spellings by new ones, and nothing else. It proves nothing
//! and changes no contract. See `frontend::parser::spellings` for the rules.

use crate::ast::Span;
use crate::fmt;
use crate::frontend::workspace::walk;
use crate::frontend::workspace::{LoadedWorkspace, Sources};
use crate::parser::{self, ParseError, Reading, Spelling, parse_module, syntax_fix};
use crate::rewrite::{Edits, SourceChange, keeps_comments, write_respelled};
use checked::Facts;
use embedded::{Code, Decoded, code_blocks, here_documents, is_program, rust_strings};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

mod checked;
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
    refused: Refused,
}

/// The rules and the old texts of the fixes that would change the program.
type Refused = BTreeSet<(&'static str, String)>;

/// The code of an edit that makes a text parse.
const REPAIR: &str = "PARSE_ERROR";

/// The module `src` with new spellings. An error if the text has a mistake that no fix is known for.
pub fn respell(src: &str) -> Result<Respelled, ParseError> {
    respell_module(src, |_| None)
}

/// `respell` for the file `path`, whose imports have types, too.
fn respell_file(path: &Path, src: &str) -> Result<Respelled, ParseError> {
    respell_module(src, |text| {
        let mut sources = Sources::disk().with_old_syntax();
        sources.insert(path, text.into());
        sources.load(path).ok()
    })
}

pub(crate) fn respell_module(
    src: &str,
    load: impl Fn(&str) -> Option<LoadedWorkspace>,
) -> Result<Respelled, ParseError> {
    let mut text = src.to_string();
    let mut repairs = 0;
    while let Err(e) = parse_module(&text) {
        // Each of these fixes moves the error on. The limit is for a mistake in one of them.
        let fix = syntax_fix(&text, &e).filter(|_| repairs < src.len());
        let fix = fix.ok_or(e)?;
        text.replace_range(fix.span.start..fix.span.end, &fix.replacement);
        repairs += 1;
    }
    let mut readings = Decoded::readings(&text, Code::Plain);
    let workspace = load(&text);
    let workspace = workspace.as_ref().map(|ws| (ws, ws.entry_module.as_str()));
    let mut done = respell_code(&text, readings.remove(0), workspace)?;
    if repairs > 0 {
        done.applied.insert(REPAIR, repairs);
    }
    Ok(done)
}

/// A Rust source with new spellings in the programs of its string literals. A literal that is no
/// program or does not parse stays: a test can show a mistake.
pub fn respell_rust(src: &str) -> Respelled {
    respell_parts(src, rust_strings(src), is_program)
}

/// A shell script with new spellings in the programs of its here-documents.
pub fn respell_shell(src: &str) -> Respelled {
    respell_parts(src, here_documents(src), is_program)
}

/// A Markdown text with new spellings in its `axiom` code blocks. One that does not parse stays, and
/// is in `unread`.
pub fn respell_markdown(src: &str) -> Respelled {
    respell_parts(src, code_blocks(src), |_| true)
}

/// Takes the fix from those of `spellings` that `respell` leaves for a person. They are in `text`,
/// the module `name` of `workspace`.
pub(crate) fn keep_safe_fixes(
    spellings: &mut [Spelling],
    text: &str,
    workspace: &LoadedWorkspace,
    name: &str,
) {
    if spellings.iter().all(|s| s.fix.is_none()) {
        return;
    }
    let reading = Decoded::readings(text, Code::Plain).remove(0);
    let done = respell_code(text, reading, Some((workspace, name)));
    let done = done.ok().filter(|done| !done.applied.is_empty());
    for s in spellings {
        let old = || text[s.span.start..s.span.end].to_string();
        let is_safe = |done: &Respelled| !done.refused.contains(&(s.code, old()));
        if !done.as_ref().is_some_and(is_safe) {
            s.fix = None;
        }
    }
}

fn respell_parts(
    src: &str,
    parts: Vec<(Range<usize>, Code)>,
    is_program: fn(&str) -> bool,
) -> Respelled {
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
            match respell_code(raw, reading, None) {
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

/// A rule, the old text, and the edits of the source for it.
type Fix = (&'static str, String, parser::Edits);

/// A text on its way to the new spellings.
struct Draft<'a> {
    /// The source, and the program in it.
    text: String,
    reading: Decoded,
    parsed: Reading,
    workspace: Option<(&'a LoadedWorkspace, &'a str)>,
    applied: BTreeMap<&'static str, usize>,
    refused: Refused,
}

/// The program `raw`, which `reading` decodes. The places of the result are offsets in its text.
/// `workspace` has the module, by this name, and its imports.
fn respell_code(
    raw: &str,
    reading: Decoded,
    workspace: Option<(&LoadedWorkspace, &str)>,
) -> Result<Respelled, ParseError> {
    let parsed = Reading::new(&reading.text, 0).map_err(|mut e| {
        if reading.is_embedded() {
            e.span.start = reading.place(e.span.start);
        }
        e
    })?;
    let mut draft = Draft {
        text: raw.into(),
        reading,
        parsed,
        workspace,
        applied: BTreeMap::new(),
        refused: BTreeSet::new(),
    };
    let mut spellings = draft.spellings();
    // The strict comparison is for the fixes that keep the tree, so they go first.
    for same_tree in [true, false, true] {
        let mut facts = None;
        loop {
            let fixes = draft.fixes(&spellings, same_tree);
            if fixes.is_empty() {
                break;
            }
            if !same_tree && facts.is_none() {
                facts = Some(draft.facts(&draft.reading.text));
            }
            draft.apply(&fixes, facts.as_ref());
            spellings = draft.spellings();
        }
    }
    for s in &mut spellings {
        let old = &draft.reading.text[s.span.start..s.span.end];
        if draft.refused.contains(&(s.code, old.to_string())) {
            s.fix = None;
        }
    }
    if draft.reading.is_embedded() {
        for s in &mut spellings {
            let end = draft.reading.place(s.span.end);
            s.span.start = draft.reading.place(s.span.start);
            s.span.end = end.max(s.span.start);
        }
    }
    Ok(Respelled {
        text: draft.text,
        applied: draft.applied,
        left: spellings,
        unread: Vec::new(),
        refused: draft.refused,
    })
}

impl Draft<'_> {
    fn spellings(&self) -> Vec<Spelling> {
        let mut found = self.spellings_of(&self.parsed, &self.reading.text);
        // The methods of a text call the functions of this module, which would then call themselves.
        if self.parsed.module.name == "std_result" {
            for s in found.iter_mut().filter(|s| s.code == "SYNTAX_TEXT_METHOD") {
                s.fix = None;
                s.edits.clear();
            }
        }
        found
    }

    fn spellings_of(&self, parsed: &Reading, text: &str) -> Vec<Spelling> {
        let types = match self.workspace {
            Some((ws, name)) => ws.site_types([(name, parsed)].into()),
            None if parsed.needs_types() => crate::stdlib::site_types(&parsed.module),
            None => Default::default(),
        };
        parsed.spellings(text, &types)
    }

    /// What has to stay the same about the program `text`.
    fn facts(&self, text: &str) -> Option<Facts> {
        // A program with a name that is gone has errors that the new name ends.
        let mut text = text.to_string();
        let mut parsed = Reading::new(&text, 0).ok()?;
        while parsed.has_gone() {
            let gone = self.spellings_of(&parsed, &text).into_iter();
            let edits: Vec<_> = gone
                .filter(Spelling::is_gone)
                .flat_map(|s| s.edits)
                .collect();
            if edits.is_empty() {
                break;
            }
            text = Edits::apply_ranges(&text, edits).ok()?;
            parsed = Reading::new(&text, 0).ok()?;
        }
        let module = parse_module(&text).ok()?;
        Some(match self.workspace {
            Some((ws, name)) => Facts::of(&ws.merged_with(&[(name, &module)].into())),
            None => Facts::of(&module),
        })
    }

    /// Makes as many of `fixes` as possible. `facts` are those of the program before, for fixes that
    /// change the tree.
    fn apply(&mut self, fixes: &[Fix], facts: Option<&Option<Facts>>) {
        if let Some((text, reading, parsed)) = self.edited(fixes, facts) {
            (self.text, self.reading, self.parsed) = (text, reading, parsed);
            for (code, _, _) in fixes {
                *self.applied.entry(code).or_insert(0) += 1;
            }
        } else if let [(code, old, _)] = fixes {
            self.refused.insert((code, old.clone()));
        } else {
            // From the end, so that the places of the other edits stay right.
            let (first, second) = fixes.split_at(fixes.len() / 2);
            self.apply(second, facts);
            self.apply(first, facts);
        }
    }

    /// The text with all of `fixes`, if it is the same program.
    fn edited(
        &self,
        fixes: &[Fix],
        facts: Option<&Option<Facts>>,
    ) -> Option<(String, Decoded, Reading)> {
        let edits = fixes.iter().flat_map(|(_, _, edits)| edits.clone());
        let text = Edits::apply_ranges(&self.text, edits.collect()).ok()?;
        let reading = self.reading.again(&text)?;
        let parsed = Reading::new(&reading.text, 0).ok()?;
        keeps_comments(&self.reading.text, &reading.text).ok()?;
        let same = match facts {
            Some(facts) => facts.is_some() && *facts == self.facts(&reading.text),
            None => fmt::same_program(&self.parsed.module, &parsed.module),
        };
        same.then_some((text, reading, parsed))
    }

    /// The fixes for some of `spellings` that do not overlap. An inner one goes before the one around
    /// it, which the next round makes again from the new text.
    fn fixes(&self, spellings: &[Spelling], same_tree: bool) -> Vec<Fix> {
        let reading = &self.reading;
        let mut fixes: Vec<_> = spellings
            .iter()
            .filter(|s| s.same_tree == same_tree && !s.edits.is_empty())
            .filter(|s| !reading.meets_hole(&(s.span.start..s.span.end)))
            .map(|s| (s, reading.text[s.span.start..s.span.end].to_string()))
            .filter(|(s, old)| !self.refused.contains(&(s.code, old.clone())))
            .collect();
        fixes.sort_by_key(|(s, _)| (s.span.end, std::cmp::Reverse(s.span.start)));
        let mut end = 0;
        fixes.retain(|(s, _)| {
            let free = s.span.start >= end;
            if free {
                end = s.span.end;
            }
            free
        });
        let edits = |(s, old): (&Spelling, String)| {
            let edits = s.edits.iter();
            let edits = edits.map(|(range, text)| reading.edit(range, text));
            Some((s.code, old, edits.collect::<Option<Vec<_>>>()?))
        };
        fixes.into_iter().filter_map(edits).collect()
    }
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

/// Adds `syntax_warnings` to a report if there are old spellings. Those with a fix are errors of the
/// loader, so these are for a person.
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
        "\n[Old Syntax: {} place(s) to change by hand]\n",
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

/// Runs `axiom fix --syntax` for a file, or for each Axiom, Rust, shell and Markdown file below a
/// folder.
/// Returns the report and whether nothing is left to do by hand.
pub(crate) fn run(path: &Path, write: bool, json: bool) -> Result<(String, bool), String> {
    let mut outcomes = Vec::new();
    for path in sources(path)? {
        let old = std::fs::read_to_string(&path)
            .map_err(|e| format!("error reading '{}': {e}", path.display()))?;
        let result = match path.extension().and_then(|e| e.to_str()) {
            Some("rs") => Ok(respell_rust(&old)),
            Some("sh") => Ok(respell_shell(&old)),
            Some("md") => Ok(respell_markdown(&old)),
            _ => respell_file(&path, &old),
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

/// Whether the file has a program. A script copies a `.ax.in` to a folder with its imports.
pub(crate) fn is_program_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "ax") || is_template(path)
}

fn is_template(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.as_encoded_bytes().ends_with(b".ax.in"))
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
        let source = is_program_file(&path)
            || path
                .extension()
                .is_some_and(|e| e == "rs" || e == "sh" || e == "md");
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
