//! The programs in the string literals of Rust sources, in the here-documents of shell scripts and
//! in the code blocks of Markdown texts.
//! An edit of a program becomes an edit of the literal, and the rest of the literal stays.

use std::collections::BTreeMap;
use std::ops::Range;

/// How a file writes the text of a program.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Code {
    /// The file is the program, or it stands between `<<'EOF'` and `EOF`, or in Markdown.
    Plain,
    /// `r#"..."#`, with this number of `#`.
    Raw(usize),
    /// `"..."` with escapes.
    Escaped,
    /// After `<<EOF`, where the shell replaces `$name`.
    Shell,
}

/// A program as the parser reads it. Each part that another text replaces is a made-up name.
pub(super) struct Decoded {
    pub text: String,
    /// The source of each byte of `text`. None if both are the same.
    places: Option<Vec<Range<usize>>>,
    holes: Vec<Range<usize>>,
    code: Code,
    template: bool,
}

/// A character of a program, or a hole with the source of its value.
struct Piece {
    text: String,
    source: Range<usize>,
    is_hole: bool,
}

impl Decoded {
    /// `raw` in the order that fits best: as it is, or as a template for `format!`.
    pub fn readings(raw: &str, code: Code) -> Vec<Self> {
        if code == Code::Plain {
            return vec![Self {
                text: raw.into(),
                places: None,
                holes: Vec::new(),
                code,
                template: false,
            }];
        }
        let Some(pieces) = pieces(raw, code) else {
            return Vec::new();
        };
        let template = matches!(code, Code::Raw(_) | Code::Escaped)
            .then(|| template(raw, &pieces))
            .flatten();
        let mut readings = vec![Self::of(pieces, code, false)];
        readings.extend(template.map(|pieces| Self::of(pieces, code, true)));
        readings
    }

    fn of(pieces: Vec<Piece>, code: Code, template: bool) -> Self {
        let mut decoded = Self {
            text: String::new(),
            places: None,
            holes: Vec::new(),
            code,
            template,
        };
        let mut places = Vec::new();
        for piece in pieces {
            let start = decoded.text.len();
            decoded.text += &piece.text;
            places.resize(decoded.text.len(), piece.source);
            if piece.is_hole {
                decoded.holes.push(start..decoded.text.len());
            }
        }
        decoded.places = Some(places);
        decoded
    }

    /// The same way to read another text.
    pub fn again(&self, raw: &str) -> Option<Self> {
        let mut readings = Self::readings(raw, self.code).into_iter();
        readings.find(|r| r.template == self.template)
    }

    pub(crate) fn is_embedded(&self) -> bool {
        self.places.is_some()
    }

    /// Where the byte `at` of the program comes from.
    pub fn place(&self, at: usize) -> usize {
        match &self.places {
            None => at,
            Some(places) => places
                .get(at)
                .map(|p| p.start)
                .or_else(|| places.last().map(|p| p.end))
                .unwrap_or(0),
        }
    }

    /// Whether `range` has a hole or stands next to one. Its value could be anything, also nothing.
    pub(crate) fn meets_hole(&self, range: &Range<usize>) -> bool {
        let meets = |h: &Range<usize>| h.start <= range.end && range.start <= h.end;
        self.holes.iter().any(meets)
    }

    /// The edit of the source for an edit of the program.
    pub fn edit(&self, range: &Range<usize>, text: &str) -> Option<(Range<usize>, String)> {
        let Some(places) = &self.places else {
            return Some((range.clone(), text.into()));
        };
        let source = if range.is_empty() {
            let at = match range.start.checked_sub(1) {
                Some(last) => places[last].end,
                None => self.place(0),
            };
            at..at
        } else {
            places[range.start].start..places[range.end - 1].end
        };
        let mut text = text.to_string();
        if self.template {
            text = text.replace('{', "{{").replace('}', "}}");
        }
        let text = match self.code {
            Code::Plain => text,
            Code::Raw(hashes) => {
                let end = format!("\"{}", "#".repeat(hashes));
                if text.contains(&end) || hashes > 0 && text.ends_with('"') {
                    return None;
                }
                text
            }
            Code::Escaped => text.replace('\\', "\\\\").replace('"', "\\\""),
            Code::Shell => {
                // A `\` stays one before anything that the shell does not know.
                let mut out = String::new();
                let mut chars = text.chars().peekable();
                while let Some(c) = chars.next() {
                    let last = !matches!(chars.peek(), Some(c) if !"$`\\\n".contains(*c));
                    if matches!(c, '$' | '`') || c == '\\' && last {
                        out.push('\\');
                    }
                    out.push(c);
                }
                out
            }
        };
        Some((source, text))
    }
}

/// The made-up name for the source of a value. The same source has the same name.
fn hole(names: &mut BTreeMap<String, usize>, value: &str) -> String {
    let next = names.len();
    // Two values without a name can differ.
    let key = if value.is_empty() {
        format!("#{next}")
    } else {
        value.into()
    };
    format!("axhole_{}", names.entry(key).or_insert(next))
}

fn pieces(raw: &str, code: Code) -> Option<Vec<Piece>> {
    let mut out = Vec::new();
    let mut names = BTreeMap::new();
    let mut at = 0;
    while let Some(first) = raw[at..].chars().next() {
        let rest = &raw[at..];
        let next = rest[first.len_utf8()..].chars().next();
        let (text, len, is_hole) = match (code, first) {
            (Code::Escaped, '\\') => {
                let (text, len) = unescape(rest)?;
                (text, len, false)
            }
            (Code::Shell, '\\') => match next {
                Some('\n') => (String::new(), 2, false),
                Some(c @ ('$' | '`' | '\\')) => (c.into(), 2, false),
                _ => ("\\".into(), 1, false),
            },
            (Code::Shell, '$') if value_len(rest).is_some() => {
                let len = value_len(rest)?;
                (hole(&mut names, &rest[..len]), len, true)
            }
            // A command can hold anything.
            (Code::Shell, '`') => return None,
            _ => (first.into(), first.len_utf8(), false),
        };
        out.push(Piece {
            text,
            source: at..at + len,
            is_hole,
        });
        at += len;
    }
    Some(out)
}

/// The text of the escape at the start of a part of a Rust string, and its length.
fn unescape(rest: &str) -> Option<(String, usize)> {
    let simple = |c: char| Some((c.to_string(), 2));
    match rest[1..].chars().next()? {
        'n' => simple('\n'),
        't' => simple('\t'),
        'r' => simple('\r'),
        '0' => simple('\0'),
        c @ ('\\' | '"' | '\'') => simple(c),
        'x' => {
            let code = u8::from_str_radix(rest.get(2..4)?, 16).ok()?;
            Some((char::from(code).into(), 4))
        }
        'u' => {
            let end = rest.find('}')?;
            let code = rest.get(3..end)?.replace('_', "");
            let code = u32::from_str_radix(&code, 16).ok()?;
            Some((char::from_u32(code)?.into(), end + 1))
        }
        '\n' | '\r' => {
            let text = rest[1..].trim_start_matches([' ', '\t', '\n', '\r']);
            Some((String::new(), rest.len() - text.len()))
        }
        _ => None,
    }
}

/// The length of `$name`, `$1`, `${...}` or `$(...)` at the start of `rest`.
fn value_len(rest: &str) -> Option<usize> {
    let after = &rest[1..];
    let (open, close) = match after.chars().next()? {
        '{' => ('{', '}'),
        '(' => ('(', ')'),
        c if c.is_ascii_digit() || "@*#?!-".contains(c) => return Some(2),
        c if c.is_ascii_alphabetic() || c == '_' => {
            let end = after.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            return Some(1 + end.unwrap_or(after.len()));
        }
        _ => return None,
    };
    let mut depth = 0;
    for (at, c) in after.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(1 + at + 1);
            }
        }
    }
    None
}

/// `pieces` as a template for `format!`. None if they are not one with a `{{`.
fn template(raw: &str, pieces: &[Piece]) -> Option<Vec<Piece>> {
    let is = |at: usize, text: &str| pieces.get(at).is_some_and(|p| p.text == text);
    let mut out = Vec::new();
    let mut names = BTreeMap::new();
    let mut doubled = false;
    let mut at = 0;
    while let Some(piece) = pieces.get(at) {
        let (text, len, is_hole) = match piece.text.as_str() {
            brace @ ("{" | "}") if is(at + 1, brace) => {
                doubled = true;
                (brace.to_string(), 2, false)
            }
            "{" => {
                let len = (at..pieces.len()).position(|end| is(end, "}"))? + 1;
                let value = raw.get(piece.source.end..pieces[at + len - 1].source.start)?;
                // `{}` and `{:?}` take the next argument.
                let name = value.split(':').next().unwrap_or_default();
                if !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    return None;
                }
                let key = if name.is_empty() { "" } else { value };
                (hole(&mut names, key), len, true)
            }
            "}" => return None,
            text => (text.to_string(), 1, false),
        };
        out.push(Piece {
            text,
            source: piece.source.start..pieces[at + len - 1].source.end,
            is_hole,
        });
        at += len;
    }
    doubled.then_some(out)
}

/// The places of the string literals in a Rust source, without their quotes.
pub(super) fn rust_strings(src: &str) -> Vec<(Range<usize>, Code)> {
    let bytes = src.as_bytes();
    let find = |from: usize, text: &str| {
        let found = src.get(from..).and_then(|rest| rest.find(text));
        found.map_or(src.len(), |at| from + at)
    };
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'/' if bytes.get(at + 1) == Some(&b'/') => at = find(at, "\n"),
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                let mut depth = 1;
                at += 2;
                while depth > 0 && at < bytes.len() {
                    let (step, change) = match &bytes[at..] {
                        [b'/', b'*', ..] => (2, 1),
                        [b'*', b'/', ..] => (2, -1),
                        _ => (1, 0),
                    };
                    at += step;
                    depth += change;
                }
            }
            b'"' => {
                let start = at + 1;
                at = start;
                while at < bytes.len() && bytes[at] != b'"' {
                    at += 1 + usize::from(bytes[at] == b'\\');
                }
                let end = at.min(bytes.len());
                found.push((start..end, Code::Escaped));
                at = end + 1;
            }
            // A character, and not a lifetime.
            b'\'' if bytes.get(at + 1) == Some(&b'\\') => at = find(at + 3, "'") + 1,
            b'\'' => {
                let c = src[at + 1..].chars().next().map_or(0, char::len_utf8);
                let closed = bytes.get(at + 1 + c) == Some(&b'\'');
                at += if closed { 2 + c } else { 1 };
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let word = at;
                while bytes
                    .get(at)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    at += 1;
                }
                let hashes = bytes[at..].iter().take_while(|c| **c == b'#').count();
                if matches!(&src[word..at], "r" | "br" | "cr")
                    && bytes.get(at + hashes) == Some(&b'"')
                {
                    let start = at + hashes + 1;
                    let end = find(start, &format!("\"{}", "#".repeat(hashes)));
                    found.push((start..end, Code::Raw(hashes)));
                    at = end + 1 + hashes;
                }
            }
            _ => at += 1,
        }
    }
    found
}

/// The places of the here-documents in a shell script.
pub(super) fn here_documents(src: &str) -> Vec<(Range<usize>, Code)> {
    let mut found = Vec::new();
    let mut lines = src.split_inclusive('\n');
    let mut at = 0;
    while let Some(line) = lines.next() {
        at += line.len();
        // `<<<` is a string, and a `#` starts a comment.
        let Some((before, word)) = line.split_once("<<") else {
            continue;
        };
        if word.starts_with('<') || before.trim_start().starts_with('#') {
            continue;
        }
        let word = word.trim_start();
        let quoted = word.starts_with('\'') || word.starts_with('"');
        let word = word.trim_start_matches(['\'', '"']);
        let end = word.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        let word = &word[..end.unwrap_or(word.len())];
        if word.is_empty() {
            continue;
        }
        let start = at;
        for line in lines.by_ref() {
            let body = at;
            at += line.len();
            if line.trim_end_matches(['\n', '\r']) == word {
                let code = if quoted { Code::Plain } else { Code::Shell };
                found.push((start..body, code));
                break;
            }
        }
    }
    found
}

/// The places of the `axiom` code blocks in a Markdown text.
pub(super) fn code_blocks(src: &str) -> Vec<(Range<usize>, Code)> {
    let mut found = Vec::new();
    let mut lines = src.split_inclusive('\n');
    let mut at = 0;
    while let Some(line) = lines.next() {
        at += line.len();
        let line = line.trim();
        let word = line.trim_start_matches('`');
        let fence = &line[..line.len() - word.len()];
        if fence.len() < 3 {
            continue;
        }
        let start = at;
        for line in lines.by_ref() {
            let body = at;
            at += line.len();
            if line.trim() == fence {
                if matches!(word.split_whitespace().next(), Some("axiom" | "ax")) {
                    found.push((start..body, Code::Plain));
                }
                break;
            }
        }
    }
    found
}

/// Whether `text` looks like the items of a program.
pub(super) fn is_program(text: &str) -> bool {
    const ITEMS: [&str; 10] = [
        "fn",
        "struct",
        "enum",
        "table",
        "typestate",
        "trait",
        "impl",
        "test",
        "effect",
        "type",
    ];
    if text.trim_start().starts_with("module ") {
        return true;
    }
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let mut words = text.split_whitespace().peekable();
    let mut item = false;
    while let Some(word) = words.next() {
        let word = word.rsplit(|c| !is_name(c)).next().unwrap_or_default();
        let named = words
            .peek()
            .is_some_and(|w| w.starts_with(|c| is_name(c) || c == '"'));
        item |= named && ITEMS.contains(&word);
    }
    item && text.contains('{')
}
