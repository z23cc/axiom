//! S-expressions shared by SMT-LIB problems, Alethe proofs and RARE rules.

/// Bounds every recursion over untrusted input, here and over terms.
pub(super) const MAX_DEPTH: usize = 2048;

#[derive(Clone, Debug)]
pub(super) enum Sexp {
    Symbol(String),
    Keyword(String),
    /// A token starting with a digit, or with `-` and a digit. Not yet validated.
    Number(String),
    Text(String),
    List(Vec<Sexp>),
}

impl Sexp {
    pub fn symbol(&self) -> Option<&str> {
        match self {
            Sexp::Symbol(s) => Some(s),
            _ => None,
        }
    }

    pub fn list(&self) -> Option<&[Sexp]> {
        match self {
            Sexp::List(items) => Some(items),
            _ => None,
        }
    }

    pub(crate) fn is_keyword(&self, expected: &str) -> bool {
        matches!(self, Sexp::Keyword(k) if k == expected)
    }
}

fn is_number(token: &str) -> bool {
    token
        .strip_prefix('-')
        .unwrap_or(token)
        .starts_with(|c: char| c.is_ascii_digit())
}

pub(super) fn parse(src: &str) -> Result<Vec<Sexp>, String> {
    let mut open: Vec<Vec<Sexp>> = Vec::new();
    let mut items = Vec::new();
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        let item = match c {
            c if c.is_ascii_whitespace() => continue,
            ';' => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
                continue;
            }
            '(' => {
                if open.len() == MAX_DEPTH {
                    return Err(format!("expression nested deeper than {MAX_DEPTH}"));
                }
                open.push(std::mem::take(&mut items));
                continue;
            }
            ')' => {
                let outer = open.pop().ok_or("unmatched ')'")?;
                Sexp::List(std::mem::replace(&mut items, outer))
            }
            '|' => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('|') => break,
                        Some('\\') | None => return Err("malformed quoted symbol".into()),
                        Some(c) => name.push(c),
                    }
                }
                Sexp::Symbol(name)
            }
            '"' => {
                let mut text = String::new();
                loop {
                    match chars.next() {
                        Some('"') if chars.next_if_eq(&'"').is_some() => text.push('"'),
                        Some('"') => break,
                        Some(c) => text.push(c),
                        None => return Err("unterminated string".into()),
                    }
                }
                Sexp::Text(text)
            }
            c => {
                let mut token = String::from(c);
                while let Some(c) = chars.next_if(|c| {
                    !c.is_ascii_whitespace() && !matches!(c, '(' | ')' | ';' | '"' | '|')
                }) {
                    token.push(c);
                }
                if is_number(&token) {
                    Sexp::Number(token)
                } else if token.starts_with(':') {
                    Sexp::Keyword(token)
                } else {
                    Sexp::Symbol(token)
                }
            }
        };
        items.push(item);
    }
    if !open.is_empty() {
        return Err("unclosed '('".into());
    }
    Ok(items)
}
