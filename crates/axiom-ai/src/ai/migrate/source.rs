//! Translation of functions over 64-bit integers, `f64`, `bool` and strings from Python, Go and
//! Rust. Every program it returns computes what the source computes, or stops with a fault where
//! an integer leaves its 64 bits. Anything else in the source is an error with its line.

use crate::ai::evidence::is_valid_ident;
use crate::fmt::quote;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lang {
    Python,
    Go,
    Rust,
}

pub(super) fn translate(src: &str, lang: Lang) -> Result<String, String> {
    let tokens = lex(src, lang)?;
    let mut parser = Parser {
        lang,
        tokens,
        at: 0,
        signatures: BTreeMap::new(),
        scopes: Vec::new(),
        vars: Vec::new(),
        open: Vec::new(),
        numbers: Vec::new(),
        comments: Vec::new(),
        returns: Ty::Unit,
        function: String::new(),
        prints: BTreeSet::new(),
        calls: Vec::new(),
        helpers: BTreeMap::new(),
        depth: 0,
        height: 0,
    };
    parser.collect_signatures()?;
    parser.program()
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Int(i128),
    Float(f64),
    Text(String),
    Op(&'static str),
    /// The end of a statement in Python and Go.
    Newline,
    Indent,
    Dedent,
    End,
}

#[derive(Clone)]
struct Token {
    tok: Tok,
    line: usize,
    /// The comments in front of it.
    comments: Vec<String>,
}

const OPS: [&str; 52] = [
    "<<=", ">>=", "**=", "//=", "...", "..=", "&^=", "&&", "||", "==", "!=", "<=", ">=", "+=",
    "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<", ">>", "<-", "->", "=>", "::", ":=", "++", "--",
    "**", "//", "&^", "..", "+", "-", "*", "/", "%", "&", "|", "^", "=", "<", ">", "!", "(", ")",
    "{", "}", ",", ":",
];
const OTHER_OPS: [&str; 7] = [";", ".", "[", "]", "#", "?", "@"];

fn lex(src: &str, lang: Lang) -> Result<Vec<Token>, String> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut comments: Vec<String> = Vec::new();
    let mut indents = vec![0usize];
    let mut brackets = 0usize;
    let mut line = 1;
    let mut rest = src;
    let mut starts_line = true;
    loop {
        if starts_line && lang == Lang::Python {
            let text = rest.trim_start_matches([' ', '\t']);
            let spaces = &rest[..rest.len() - text.len()];
            let blank = text.starts_with(['\n', '\r', '#']) || text.is_empty();
            if brackets == 0 && !blank {
                if spaces.contains('\t') {
                    return Err(format!("line {line}: indent with spaces, not with tabs"));
                }
                let mut push = |tok| {
                    tokens.push(Token {
                        tok,
                        line,
                        comments: Vec::new(),
                    });
                };
                if spaces.len() > *indents.last().unwrap_or(&0) {
                    indents.push(spaces.len());
                    push(Tok::Indent);
                }
                while spaces.len() < *indents.last().unwrap_or(&0) {
                    indents.pop();
                    push(Tok::Dedent);
                }
                if Some(&spaces.len()) != indents.last() {
                    return Err(format!("line {line}: this indentation fits no block"));
                }
            }
        }
        starts_line = false;
        let text = rest.trim_start_matches([' ', '\t', '\r']);
        let refuse = |what: &str| Err(format!("line {line}: {what}"));
        let Some(ch) = text.chars().next() else {
            break;
        };
        let (tok, len) = match ch {
            '\n' => {
                rest = &text[1..];
                starts_line = true;
                let ends = match (lang, tokens.last().map(|t| &t.tok)) {
                    (Lang::Rust, _) | (_, None | Some(Tok::Newline)) => false,
                    (Lang::Python, Some(last)) => {
                        brackets == 0 && !matches!(last, Tok::Indent | Tok::Dedent)
                    }
                    (Lang::Go, Some(last)) => match last {
                        Tok::Op(op) => matches!(*op, ")" | "]" | "}" | "++" | "--"),
                        Tok::Word(word) => {
                            !["if", "else", "for", "func", "var", "package", "import"]
                                .contains(&word.as_str())
                        }
                        _ => true,
                    },
                };
                if ends {
                    tokens.push(Token {
                        tok: Tok::Newline,
                        line,
                        comments: Vec::new(),
                    });
                }
                line += 1;
                continue;
            }
            '#' if lang == Lang::Python => {
                let end = text.find('\n').unwrap_or(text.len());
                comments.push(text[1..end].trim().into());
                rest = &text[end..];
                continue;
            }
            '/' if lang != Lang::Python && text.starts_with("//") => {
                let end = text.find('\n').unwrap_or(text.len());
                comments.push(text[2..end].trim_start_matches(['/', '!']).trim().into());
                rest = &text[end..];
                continue;
            }
            '/' if lang != Lang::Python && text.starts_with("/*") => {
                return refuse("write this comment with `//`");
            }
            c if c.is_ascii_digit() => {
                number(text, lang).map_err(|e| format!("line {line}: {e}"))?
            }
            c if c.is_alphabetic() || c == '_' => {
                let word = |c: char| !c.is_alphanumeric() && c != '_';
                let end = text.find(word).unwrap_or(text.len());
                if text[end..].starts_with(['"', '\'']) {
                    return refuse("this kind of string has no exact form");
                }
                (Tok::Word(text[..end].into()), end)
            }
            '"' | '\'' | '`' => string(text, lang).map_err(|e| format!("line {line}: {e}"))?,
            _ => {
                let mut ops = OPS.iter().chain(&OTHER_OPS);
                let op = ops.find(|op| {
                    let known = match **op {
                        "<-" | "&^" | "&^=" => lang == Lang::Go,
                        "//" | "//=" | "**" | "**=" => lang == Lang::Python,
                        _ => true,
                    };
                    known && text.starts_with(**op)
                });
                let Some(op) = op else {
                    return refuse(&format!("`{ch}` has no exact form"));
                };
                match *op {
                    "(" | "[" | "{" => brackets += 1,
                    ")" | "]" | "}" => brackets = brackets.saturating_sub(1),
                    _ => {}
                }
                (Tok::Op(op), op.len())
            }
        };
        tokens.push(Token {
            tok,
            line,
            comments: std::mem::take(&mut comments),
        });
        line += text[..len].matches('\n').count();
        rest = &text[len..];
    }
    let ended = matches!(tokens.last().map(|t| &t.tok), Some(Tok::Newline));
    let mut ends = match ended {
        true => Vec::new(),
        false => vec![Tok::Newline],
    };
    ends.extend(indents.iter().skip(1).map(|_| Tok::Dedent));
    ends.push(Tok::End);
    if lang == Lang::Rust {
        ends = vec![Tok::End];
    }
    for tok in ends {
        tokens.push(Token {
            comments: match tok {
                Tok::End => std::mem::take(&mut comments),
                _ => Vec::new(),
            },
            tok,
            line,
        });
    }
    Ok(tokens)
}

fn number(text: &str, lang: Lang) -> Result<(Tok, usize), String> {
    let word = |c: char| !c.is_ascii_alphanumeric() && c != '_';
    let mut end = text.find(word).unwrap_or(text.len());
    let fraction = text[end..]
        .strip_prefix('.')
        .filter(|rest| !rest.starts_with(|c: char| c == '.' || c.is_alphabetic() || c == '_'));
    let digits = |end: usize| text[..end].replace('_', "");
    if let Some(fraction) = fraction {
        end += 1 + fraction.find(word).unwrap_or(fraction.len());
    }
    let written = digits(end);
    let exact = || format!("`{written}` is not a number that has an exact form");
    let lower = written.to_ascii_lowercase();
    if let Some((_, _)) = lower.split_once('.') {
        let value = lower.parse::<f64>().map_err(|_| exact())?;
        if !value.is_finite() {
            return Err(exact());
        }
        return Ok((Tok::Float(value), end));
    }
    let (radix, body) = match lower.get(..2) {
        Some("0x") => (16, &lower[2..]),
        Some("0b") => (2, &lower[2..]),
        Some("0o") => (8, &lower[2..]),
        _ if lang == Lang::Go && lower.len() > 1 && lower.starts_with('0') => (8, &lower[1..]),
        _ => (10, lower.as_str()),
    };
    let value = i128::from_str_radix(body, radix).map_err(|_| exact())?;
    if value > u64::MAX as i128 {
        return Err(format!("`{written}` has more than 64 bits"));
    }
    Ok((Tok::Int(value), end))
}

fn string(text: &str, lang: Lang) -> Result<(Tok, usize), String> {
    let quote = text.chars().next().unwrap_or('"');
    let long = lang == Lang::Python && text.starts_with(&quote.to_string().repeat(3));
    if (quote == '`' && lang != Lang::Go) || (quote == '\'' && lang != Lang::Python) {
        return Err(format!("`{quote}` has no exact form"));
    }
    let close = quote.to_string().repeat(if long { 3 } else { 1 });
    let mut out = String::new();
    let mut at = close.len();
    loop {
        let rest = &text[at..];
        if rest.starts_with(&close) {
            return Ok((Tok::Text(out), at + close.len()));
        }
        let mut chars = rest.chars();
        let ch = chars.next().ok_or("this string has no end")?;
        at += ch.len_utf8();
        match ch {
            '\\' if quote != '`' => {
                let escape = chars.next().ok_or("this string has no end")?;
                at += escape.len_utf8();
                out.push(match escape {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    '\\' | '"' => escape,
                    '\'' if lang != Lang::Go => escape,
                    _ => return Err(format!("`\\{escape}` in a string has no exact form")),
                });
            }
            '\n' if quote != '`' && !long => return Err("this string has no end".into()),
            '\r' => return Err("a string over several lines needs LF line ends".into()),
            _ => out.push(ch),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ty {
    Unit,
    Bool,
    Str,
    F64,
    I64,
    U64,
    /// An integer constant that takes the type of its neighbour.
    Constant,
    /// The type of a Rust variable that a later line decides.
    Open(usize),
}

impl Ty {
    fn is_int(self) -> bool {
        matches!(self, Ty::I64 | Ty::U64 | Ty::Constant | Ty::Open(_))
    }

    fn name(self) -> &'static str {
        match self {
            Ty::Unit => "no value",
            Ty::Bool => "bool",
            Ty::Str => "str",
            Ty::F64 => "f64",
            Ty::I64 => "i64",
            Ty::U64 => "u64",
            Ty::Constant | Ty::Open(_) => "integer",
        }
    }
}

struct Value {
    ty: Ty,
    text: String,
    /// The value of every expression with the type `Constant`.
    constant: Option<i128>,
    /// A Go constant has not yet been rounded to a typed float64.
    untyped_float: bool,
    /// The least and the greatest value on the way to a constant.
    range: (i128, i128),
    /// Its text is a number without a sign, which is a u64 where nothing else gives it a type.
    bare: bool,
    /// The variables it reads, as indexes of `vars`.
    reads: Vec<usize>,
    calls: bool,
    /// Its text is a row of these operators in brackets.
    chain: Option<Chain>,
}

/// Operators of one level, which group from the left in every language.
#[derive(Clone, Copy, PartialEq)]
enum Chain {
    Sum,
    Product,
    And,
    Or,
}

impl Chain {
    fn of(op: &str) -> Option<Chain> {
        match op {
            "+" | "-" => Some(Chain::Sum),
            "*" => Some(Chain::Product),
            "&&" => Some(Chain::And),
            "||" => Some(Chain::Or),
            _ => None,
        }
    }
}

impl Value {
    fn new(ty: Ty, text: impl Into<String>) -> Self {
        Value {
            ty,
            text: text.into(),
            constant: None,
            untyped_float: false,
            range: (0, 0),
            bare: false,
            reads: Vec::new(),
            calls: false,
            chain: None,
        }
    }

    fn constant(value: i128) -> Self {
        let text = match value {
            v if v == i64::MIN as i128 => "I64.MIN".into(),
            v if v < 0 => format!("({v})"),
            v => v.to_string(),
        };
        Value {
            constant: Some(value),
            range: (value, value),
            bare: value >= 0,
            ..Value::new(Ty::Constant, text)
        }
    }

    fn with(mut self, parts: &[&Value]) -> Self {
        for part in parts {
            self.reads.extend(&part.reads);
            self.calls |= part.calls;
        }
        self
    }

    /// The text in front of a block.
    fn condition(&self) -> String {
        if self.text.starts_with('(') {
            self.text.clone()
        } else {
            format!("({})", self.text)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Parameter,
    Local,
    Loop,
}

struct Var {
    name: String,
    ty: Ty,
    role: Role,
    changes: usize,
}

#[derive(Clone)]
struct Signature {
    params: Vec<(String, Ty)>,
    ret: Ty,
}

/// The statements of a block, and the value at its end in Rust.
struct Body {
    text: String,
    value: Option<Value>,
}

struct Parser {
    lang: Lang,
    tokens: Vec<Token>,
    at: usize,
    signatures: BTreeMap<String, Signature>,
    scopes: Vec<BTreeMap<String, usize>>,
    vars: Vec<Var>,
    /// What is known of each `Ty::Open`.
    open: Vec<Option<Ty>>,
    /// The numbers that the type of a `Ty::Open` has to hold, with their lines.
    numbers: Vec<(i128, Ty, usize)>,
    comments: Vec<String>,
    returns: Ty,
    function: String,
    prints: BTreeSet<String>,
    calls: Vec<(String, String)>,
    /// The functions for `/` and `%` of Rust that the program needs, with their text.
    helpers: BTreeMap<String, String>,
    /// The levels of Axiom around the code that is translated now.
    depth: usize,
    /// The levels of Axiom in what the innermost open `nested` call has written.
    height: usize,
}

type Parsed<T> = Result<T, String>;

/// The Axiom parser accepts 500 levels. The rest is for the function around them.
const MAX_HEIGHT: usize = 480;

impl Parser {
    /// Runs `f`, whose result has `levels` more levels of Axiom around it.
    fn nested<T>(&mut self, levels: usize, f: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.depth + levels > MAX_HEIGHT {
            return self.too_deep();
        }
        self.depth += levels;
        let outer = std::mem::take(&mut self.height);
        let result = f(self)?;
        self.depth -= levels;
        self.grow(levels)?;
        self.height = self.height.max(outer);
        Ok(result)
    }

    fn grow(&mut self, levels: usize) -> Parsed<()> {
        self.height += levels;
        if self.height > MAX_HEIGHT {
            return self.too_deep();
        }
        Ok(())
    }

    fn too_deep<T>(&self) -> Parsed<T> {
        self.refuse(format!(
            "nested more than {MAX_HEIGHT} levels deep, use a variable or a function for a part of it"
        ))
    }

    fn peek(&self) -> &Tok {
        &self.tokens[self.at].tok
    }

    fn next_is(&self, nth: usize, op: &str) -> bool {
        matches!(self.tokens.get(self.at + nth).map(|t| &t.tok), Some(Tok::Op(o)) if *o == op)
    }

    fn is(&self, op: &str) -> bool {
        self.next_is(0, op)
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Tok::Word(w) if w == word)
    }

    fn refuse<T>(&self, why: impl AsRef<str>) -> Parsed<T> {
        let line = self.tokens[self.at].line;
        Err(format!("line {line}: {}", why.as_ref()))
    }

    fn unexpected<T>(&self) -> Parsed<T> {
        let what = match self.peek() {
            Tok::Word(word) => format!("`{word}`"),
            Tok::Op(op) => format!("`{op}`"),
            Tok::Int(n) => format!("`{n}`"),
            Tok::Float(n) => format!("`{n}`"),
            Tok::Text(_) => "this string".into(),
            Tok::Newline => "the end of the line".into(),
            Tok::Indent | Tok::Dedent => "this indentation".into(),
            Tok::End => "the end of the file".into(),
        };
        self.refuse(format!("{what} has no exact form here"))
    }

    fn bump(&mut self) -> Tok {
        let last = self.tokens.len() - 1;
        let token = &mut self.tokens[self.at];
        self.comments.append(&mut token.comments);
        let tok = token.tok.clone();
        self.at = (self.at + 1).min(last);
        tok
    }

    fn eat(&mut self, op: &str) -> bool {
        let found = self.is(op);
        if found {
            self.bump();
        }
        found
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.is_word(word);
        if found {
            self.bump();
        }
        found
    }

    fn expect(&mut self, op: &str) -> Parsed<()> {
        if self.eat(op) {
            return Ok(());
        }
        self.unexpected()
    }

    fn name(&mut self) -> Parsed<String> {
        let Tok::Word(name) = self.peek().clone() else {
            return self.unexpected();
        };
        if !is_valid_ident(&name) {
            return self.refuse(format!("`{name}` is a word of Axiom, use another name"));
        }
        self.bump();
        Ok(name)
    }

    /// The comments since the last statement.
    fn take_comments(&mut self, pad: &str) -> String {
        let at = self.at;
        self.comments.append(&mut self.tokens[at].comments);
        let comments = std::mem::take(&mut self.comments);
        let line = |c: String| format!("{pad}// {c}").trim_end().to_string() + "\n";
        comments.into_iter().map(line).collect()
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek(), Tok::Newline) || (self.lang != Lang::Python && self.is(";")) {
            self.bump();
        }
    }

    fn end_statement(&mut self) -> Parsed<()> {
        let ended = match self.lang {
            Lang::Python => matches!(self.peek(), Tok::Newline),
            Lang::Go => matches!(self.peek(), Tok::Newline) || self.is(";"),
            Lang::Rust => self.is(";"),
        };
        if ended {
            self.bump();
            Ok(())
        } else if self.is("}") && self.lang != Lang::Python {
            Ok(())
        } else {
            self.unexpected()
        }
    }

    // --- Functions ---

    fn keyword(&self) -> &'static str {
        match self.lang {
            Lang::Python => "def",
            Lang::Go => "func",
            Lang::Rust => "fn",
        }
    }

    fn collect_signatures(&mut self) -> Parsed<()> {
        let keyword = self.keyword();
        // `bump` moves the comments of the headers.
        let tokens = self.tokens.clone();
        while *self.peek() != Tok::End {
            if self.is_word(keyword) {
                self.bump();
                let line = self.at;
                let (name, signature) = self.header()?;
                if self.signatures.insert(name.clone(), signature).is_some() {
                    self.at = line;
                    return self.refuse(format!("there are two functions `{name}`"));
                }
            } else {
                self.at += 1;
            }
        }
        self.at = 0;
        self.tokens = tokens;
        self.comments.clear();
        Ok(())
    }

    fn program(&mut self) -> Parsed<String> {
        self.skip_newlines();
        let mut module = match self.lang {
            Lang::Python => "migrated_python".to_string(),
            Lang::Go => "migrated_go".into(),
            Lang::Rust => "migrated_code".into(),
        };
        let mut top = self.take_comments("");
        if self.lang == Lang::Go && self.eat_word("package") {
            module = self.name()?;
            self.end_statement()?;
            self.skip_newlines();
            if self.is_word("import") {
                self.go_import()?;
            }
        }
        let mut functions = Vec::new();
        loop {
            self.skip_newlines();
            top.push_str(&self.take_comments(""));
            if *self.peek() == Tok::End {
                break;
            }
            if self.lang == Lang::Rust {
                self.eat_word("pub");
            }
            if !self.is_word(self.keyword()) {
                return self.refuse("only functions can be translated");
            }
            self.bump();
            functions.push((std::mem::take(&mut top), self.function()?));
        }
        let mut out = format!("module {module}\n\n");
        self.spread_effects();
        for (comments, (name, header, body)) in functions {
            let uses = match self.prints.contains(&name) {
                true => " uses { Console }",
                false => "",
            };
            out.push_str(&format!("{comments}{header}{uses} {{\n{body}}}\n\n"));
        }
        for helper in self.helpers.values() {
            out.push_str(helper);
        }
        out.push_str(&top);
        self.close_types(out)
    }

    /// `fmt` is the only package with a function that has a translation.
    fn go_import(&mut self) -> Parsed<()> {
        self.bump();
        let group = self.eat("(");
        loop {
            self.skip_newlines();
            match self.peek() {
                Tok::Text(package) if package == "fmt" => {
                    self.bump();
                    if !group {
                        return self.end_statement();
                    }
                }
                Tok::Op(")") if group => {
                    self.bump();
                    return self.end_statement();
                }
                _ => return self.refuse("only the package `fmt` can be translated"),
            }
        }
    }

    fn spread_effects(&mut self) {
        loop {
            let callers = self.calls.iter().filter(|(_, to)| self.prints.contains(to));
            let new: Vec<String> = callers
                .map(|(from, _)| from.clone())
                .filter(|from| !self.prints.contains(from))
                .collect();
            if new.is_empty() {
                return;
            }
            self.prints.extend(new);
        }
    }

    /// Write the types that later lines have decided.
    fn close_types(&self, text: String) -> Parsed<String> {
        let mut out = String::new();
        for (nth, part) in text.split('\u{1}').enumerate() {
            if nth % 2 == 0 {
                out.push_str(part);
                continue;
            }
            let mut words = part.split(' ');
            let mut word = || words.next().unwrap_or_default();
            let (id, line, name) = (word(), word(), word());
            match self.settled(Ty::Open(id.parse().unwrap_or_default())) {
                Ty::Open(_) => {
                    return Err(format!(
                        "line {line}: `{name}` is an i32 in Rust, and only 64-bit integers have an exact form"
                    ));
                }
                ty => out.push_str(ty.name()),
            }
        }
        for (number, ty, line) in &self.numbers {
            fits(*number, self.settled(*ty), *line)?;
        }
        Ok(out)
    }

    fn header(&mut self) -> Parsed<(String, Signature)> {
        let name = self.name()?;
        self.expect("(")?;
        let mut params: Vec<(String, Ty)> = Vec::new();
        let mut untyped = Vec::new();
        while !self.is(")") {
            if self.lang == Lang::Rust {
                self.eat_word("mut");
            }
            let param = self.name()?;
            let taken = params.iter().any(|(n, _)| *n == param) || untyped.contains(&param);
            if taken {
                return self.refuse(format!("there are two parameters `{param}`"));
            }
            untyped.push(param);
            match self.lang {
                Lang::Go if self.is(",") => {}
                Lang::Go => {
                    let ty = self.ty()?;
                    params.extend(untyped.drain(..).map(|name| (name, ty)));
                }
                _ => {
                    if !self.is(":") {
                        return self.refuse("a parameter needs a type");
                    }
                    self.bump();
                    let ty = self.ty()?;
                    params.extend(untyped.drain(..).map(|name| (name, ty)));
                }
            }
            if !self.eat(",") {
                break;
            }
        }
        if !untyped.is_empty() {
            return self.refuse("a parameter needs a type");
        }
        self.expect(")")?;
        let has_type = match self.lang {
            Lang::Go => !self.is("{"),
            _ => self.eat("->"),
        };
        let ret = if !has_type || (self.lang == Lang::Python && self.eat_word("None")) {
            Ty::Unit
        } else {
            self.ty()?
        };
        Ok((name, Signature { params, ret }))
    }

    fn ty(&mut self) -> Parsed<Ty> {
        let Tok::Word(name) = self.peek().clone() else {
            return self.unexpected();
        };
        let ty = match (self.lang, name.as_str()) {
            (Lang::Python, "int") => Ty::U64,
            (Lang::Python, "float") => Ty::F64,
            (Lang::Go, "int" | "int64") => Ty::I64,
            (Lang::Go, "uint" | "uint64") => Ty::U64,
            (Lang::Go, "float64") | (Lang::Rust, "f64") => Ty::F64,
            (Lang::Rust, "i64" | "isize") => Ty::I64,
            (Lang::Rust, "u64" | "usize") => Ty::U64,
            (_, "bool") => Ty::Bool,
            (Lang::Python, "str") | (Lang::Go, "string") => Ty::Str,
            _ => return self.refuse(format!(
                "the type `{name}` has no exact form, only 64-bit numbers, bool and strings have"
            )),
        };
        self.bump();
        Ok(ty)
    }

    fn function(&mut self) -> Parsed<(String, String, String)> {
        let (name, Signature { params, ret }) = self.header()?;
        self.returns = ret;
        self.function = name.clone();
        self.scopes = vec![BTreeMap::new()];
        let first = self.vars.len();
        for (param, ty) in &params {
            self.declare(param, *ty, Role::Parameter);
        }
        let mut body = self.block(1)?;
        if let Some(value) = &mut body.value {
            self.unify(value, ret)?;
            body.text.push_str(&format!("    {}\n", value.text));
        } else {
            body.text = without_last_return(body.text);
        }
        let changed: String = self.vars[first..first + params.len()]
            .iter()
            .filter(|var| var.changes > 0)
            .map(|var| format!("    let mut {0} = {0};\n", var.name))
            .collect();
        let params: Vec<String> = params
            .iter()
            .map(|(name, ty)| format!("{name}: {}", ty.name()))
            .collect();
        let ret = match ret {
            Ty::Unit => String::new(),
            ty => format!(" -> {}", ty.name()),
        };
        let header = format!("fn {name}({}){ret}", params.join(", "));
        Ok((name, header, changed + &body.text))
    }

    // --- Variables and types ---

    fn declare(&mut self, name: &str, ty: Ty, role: Role) {
        let id = self.vars.len();
        self.vars.push(Var {
            name: name.into(),
            ty,
            role,
            changes: 0,
        });
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.into(), id);
        }
    }

    fn find(&self, name: &str) -> Option<usize> {
        let mut scopes = self.scopes.iter().rev();
        scopes.find_map(|scope| scope.get(name).copied())
    }

    fn variable(&self, name: &str) -> Parsed<usize> {
        match self.find(name) {
            Some(id) => Ok(id),
            None => self.refuse(format!(
                "no line in front of this sets `{name}` in this block or around it"
            )),
        }
    }

    fn settled(&self, mut ty: Ty) -> Ty {
        while let Ty::Open(id) = ty {
            match self.open.get(id).copied().flatten() {
                Some(known) => ty = known,
                None => break,
            }
        }
        ty
    }

    /// A number never decides an open type: where nothing else does, Rust takes i32.
    fn has_to_fit(&mut self, number: i128, ty: Ty) -> Parsed<()> {
        let line = self.tokens[self.at].line;
        if let Ty::Open(_) = ty {
            self.numbers.push((number, ty, line));
            return Ok(());
        }
        fits(number, ty, line)
    }

    /// Make `value` a value of the type `ty`. Returns the type of both.
    fn unify(&mut self, value: &mut Value, ty: Ty) -> Parsed<Ty> {
        let (from, to) = (self.settled(value.ty), self.settled(ty));
        let joined = match (from, to) {
            _ if from == to => to,
            (Ty::Open(id), to) if to.is_int() && to != Ty::Constant => {
                self.open[id] = Some(to);
                to
            }
            (from, Ty::Open(id)) if from.is_int() && from != Ty::Constant => {
                self.open[id] = Some(from);
                from
            }
            (Ty::Constant, to) if to.is_int() => {
                let constant = value.constant.unwrap_or_default();
                // Rust computes a constant in its type, the other languages without a limit.
                let (low, high) = match self.lang {
                    Lang::Rust => value.range,
                    _ => (constant, constant),
                };
                for number in [constant, low, high] {
                    self.has_to_fit(number, to)?;
                }
                to
            }
            (from, Ty::Constant) if from.is_int() => from,
            _ => {
                return self.refuse(format!(
                    "this mixes {} and {}, which has no exact form",
                    from.name(),
                    to.name()
                ));
            }
        };
        value.ty = joined;
        Ok(joined)
    }

    /// Give both values one type.
    fn join(&mut self, lhs: &mut Value, rhs: &mut Value) -> Parsed<Ty> {
        if self.settled(lhs.ty) == Ty::Constant {
            let ty = self.unify(lhs, rhs.ty)?;
            return self.unify(rhs, ty);
        }
        let ty = self.unify(rhs, lhs.ty)?;
        self.unify(lhs, ty)
    }

    /// The type of a new variable with this value.
    fn new_type(&mut self, value: &mut Value) -> Parsed<Ty> {
        let ty = match (self.settled(value.ty), self.lang) {
            (Ty::Constant, Lang::Python) => Ty::U64,
            (Ty::Constant, Lang::Go) => Ty::I64,
            (Ty::Constant, Lang::Rust) => {
                self.open.push(None);
                Ty::Open(self.open.len() - 1)
            }
            (Ty::Unit, _) => return self.refuse("this has no value"),
            (ty, _) => ty,
        };
        self.unify(value, ty)
    }

    fn type_text(&self, ty: Ty, name: &str) -> String {
        match ty {
            Ty::Open(id) => format!("\u{1}{id} {} {name}\u{1}", self.tokens[self.at].line),
            ty => ty.name().into(),
        }
    }

    fn let_text(&mut self, name: &str, ty: Ty, value: &Value) -> String {
        self.declare(name, ty, Role::Local);
        let ty = self.type_text(ty, name);
        format!("let mut {name}: {ty} = {};", value.text)
    }

    fn change(&mut self, name: &str) -> Parsed<usize> {
        let id = self.variable(name)?;
        if self.vars[id].role == Role::Loop {
            return self.refuse(format!("a change of the loop variable `{name}`"));
        }
        self.vars[id].changes += 1;
        Ok(id)
    }

    // --- Statements ---

    fn block(&mut self, level: usize) -> Parsed<Body> {
        self.nested(3, |p| p.open_block(level))
    }

    fn open_block(&mut self, level: usize) -> Parsed<Body> {
        let mut body = Body {
            text: String::new(),
            value: None,
        };
        let pad = "    ".repeat(level);
        self.scopes.push(BTreeMap::new());
        if self.lang == Lang::Python {
            self.expect(":")?;
            if matches!(self.peek(), Tok::Newline) {
                self.bump();
                if !matches!(self.peek(), Tok::Indent) {
                    return self.unexpected();
                }
                self.bump();
                while !matches!(self.peek(), Tok::Dedent) {
                    self.statement(level, &mut body)?;
                }
                body.text.push_str(&self.take_comments(&pad));
                self.bump();
            } else {
                self.statement(level, &mut body)?;
            }
        } else {
            self.expect("{")?;
            loop {
                self.skip_newlines();
                if self.is("}") {
                    break;
                }
                if body.value.is_some() || *self.peek() == Tok::End {
                    return self.unexpected();
                }
                self.statement(level, &mut body)?;
            }
            body.text.push_str(&self.take_comments(&pad));
            self.bump();
        }
        self.scopes.pop();
        Ok(body)
    }

    fn statement(&mut self, level: usize, body: &mut Body) -> Parsed<()> {
        let pad = "    ".repeat(level);
        let comments = self.take_comments(&pad);
        body.text.push_str(&comments);
        let word = match self.peek() {
            Tok::Word(word) => word.clone(),
            _ => String::new(),
        };
        let line = match (self.lang, word.as_str()) {
            (_, "if") => {
                let (text, value) = self.if_text(level)?;
                if let Some((ty, bare)) = value {
                    // Only the last statement of a block has a value.
                    body.value = Some(Value {
                        calls: true,
                        bare,
                        ..Value::new(ty, text)
                    });
                    return Ok(());
                }
                body.text.push_str(&format!("{pad}{text}\n"));
                return Ok(());
            }
            (_, "for") => {
                let text = self.for_text(level)?;
                body.text.push_str(&format!("{pad}{text}\n"));
                return Ok(());
            }
            (Lang::Python | Lang::Rust, "while") => {
                self.bump();
                let condition = self.condition()?;
                let inner = self.plain_block(level + 1)?;
                body.text
                    .push_str(&format!("{pad}while {condition} {{\n{inner}{pad}}}\n"));
                return Ok(());
            }
            (Lang::Rust, "loop") => {
                self.bump();
                let inner = self.plain_block(level + 1)?;
                body.text
                    .push_str(&format!("{pad}while true {{\n{inner}{pad}}}\n"));
                return Ok(());
            }
            (_, "return") => {
                self.bump();
                let empty = matches!(self.peek(), Tok::Newline) || self.is(";") || self.is("}");
                if empty != (self.returns == Ty::Unit) {
                    return self.refuse("the function does not return a value of this type");
                }
                if empty {
                    "return;".into()
                } else {
                    let mut value = self.expression()?;
                    self.unify(&mut value, self.returns)?;
                    format!("return {};", value.text)
                }
            }
            (_, "break" | "continue") => {
                self.bump();
                format!("{word};")
            }
            (Lang::Python, "pass") => {
                self.bump();
                return self.end_statement();
            }
            (Lang::Rust, "let") => {
                self.bump();
                self.eat_word("mut");
                let name = self.name()?;
                let ty = match self.eat(":") {
                    true => Some(self.ty()?),
                    false => None,
                };
                self.expect("=")?;
                self.initial(&name, ty)?
            }
            (Lang::Go | Lang::Rust, "const") => {
                return self.refuse("a constant cannot be translated, use a variable");
            }
            (Lang::Go, "var") => {
                self.bump();
                let name = self.name()?;
                let ty = match self.is("=") {
                    true => None,
                    false => Some(self.ty()?),
                };
                if self.eat("=") {
                    self.initial(&name, ty)?
                } else {
                    let zero = match ty {
                        Some(Ty::Bool) => "false",
                        Some(Ty::Str) => "\"\"",
                        Some(Ty::F64) => "0.0",
                        _ => "0",
                    };
                    let ty = ty.unwrap_or(Ty::I64);
                    self.let_text(&name, ty, &Value::new(ty, zero))
                }
            }
            _ => match self.simple(&pad)? {
                Ok(text) => text,
                Err(value) => {
                    if self.lang == Lang::Rust && self.is("}") {
                        body.value = Some(value);
                        return Ok(());
                    }
                    if value.ty != Ty::Unit && !value.calls {
                        return self.refuse("a value that nothing uses");
                    }
                    format!("{};", value.text)
                }
            },
        };
        self.end_statement()?;
        if !line.is_empty() {
            body.text.push_str(&format!("{pad}{line}\n"));
        }
        Ok(())
    }

    fn initial(&mut self, name: &str, ty: Option<Ty>) -> Parsed<String> {
        let mut value = self.expression()?;
        let ty = match ty {
            Some(ty) => self.unify(&mut value, ty)?,
            None => self.new_type(&mut value)?,
        };
        Ok(self.let_text(name, ty, &value))
    }

    /// An assignment, or the value of an expression.
    fn simple(&mut self, pad: &str) -> Parsed<Result<String, Value>> {
        if let (Lang::Python, Tok::Text(text)) = (self.lang, self.peek().clone()) {
            // The description of a function.
            self.bump();
            let lines: Vec<String> = text
                .trim()
                .lines()
                .map(|line| format!("// {}", line.trim()).trim_end().to_string())
                .collect();
            return Ok(Ok(lines.join(&format!("\n{pad}"))));
        }
        if self.is_print() {
            return self.print().map(Ok);
        }
        let assigns = (1..self.tokens.len()).find_map(|nth| {
            let word = matches!(self.tokens.get(self.at + nth - 1)?.tok, Tok::Word(_));
            match self.tokens.get(self.at + nth)?.tok {
                _ if !word && nth % 2 == 1 => Some(None),
                Tok::Op(",") if nth % 2 == 1 => None,
                Tok::Op(op) if nth % 2 == 1 => Some(Some((op, nth.div_ceil(2)))),
                _ if nth % 2 == 1 => Some(None),
                _ => None,
            }
        });
        match assigns.flatten() {
            Some(("=" | ":=", 1)) => {}
            Some((op @ ("=" | ":="), _)) => return self.assign_many(op, pad).map(Ok),
            Some((":", 1)) if self.lang == Lang::Python => {
                let name = self.name()?;
                self.bump();
                let ty = self.ty()?;
                self.expect("=")?;
                if self.find(&name).is_some() {
                    return self.refuse(format!("`{name}` has a type already"));
                }
                return self.initial(&name, Some(ty)).map(Ok);
            }
            Some((op @ ("++" | "--"), 1)) if self.lang == Lang::Go => {
                let name = self.name()?;
                self.bump();
                let id = self.change(&name)?;
                let target = self.read(id);
                let value = self.binary(&op[..1], target, Value::constant(1))?;
                return Ok(Ok(assignment(&name, &value.text)));
            }
            Some((op, 1)) if op.ends_with('=') && !matches!(op, "==" | "!=" | "<=" | ">=") => {
                let name = self.name()?;
                self.bump();
                let value = self.expression()?;
                let id = self.change(&name)?;
                let target = self.read(id);
                let mut value = self.binary(&op[..op.len() - 1], target, value)?;
                self.unify(&mut value, self.vars[id].ty)?;
                return Ok(Ok(assignment(&name, &value.text)));
            }
            _ => return self.expression().map(Err),
        }
        let name = self.name()?;
        let new = match self.lang {
            Lang::Python => self.find(&name).is_none(),
            Lang::Go => self.is(":="),
            Lang::Rust => false,
        };
        self.bump();
        if new {
            let here = self.scopes.last().is_some_and(|s| s.contains_key(&name));
            if here {
                return self.refuse(format!("`{name}` exists already"));
            }
            return self.initial(&name, None).map(Ok);
        }
        let mut value = self.expression()?;
        let id = self.change(&name)?;
        self.unify(&mut value, self.vars[id].ty)?;
        Ok(Ok(assignment(&name, &value.text)))
    }

    /// `a, b = b, a + b`. All values are computed before the first change.
    fn assign_many(&mut self, op: &str, pad: &str) -> Parsed<String> {
        if self.lang == Lang::Rust {
            return self.unexpected();
        }
        let mut names = vec![self.name()?];
        while self.eat(",") {
            names.push(self.name()?);
        }
        self.bump();
        let mut values = vec![self.expression()?];
        while self.eat(",") {
            values.push(self.expression()?);
        }
        let distinct: BTreeSet<&String> = names.iter().collect();
        if names.len() != values.len() || distinct.len() != names.len() {
            return self.refuse("both sides need the same number of different names and values");
        }
        let mut lines = Vec::new();
        let mut changes = Vec::new();
        for (name, value) in names.iter().zip(&mut values) {
            let exists = self.find(name).is_some();
            let new = match self.lang {
                Lang::Python => !exists,
                _ => op == ":=",
            };
            if new && self.scopes.last().is_some_and(|s| s.contains_key(name)) {
                return self.refuse(format!("`{name}` exists already"));
            }
            let ty = if new {
                self.new_type(value)?
            } else {
                let id = self.change(name)?;
                self.unify(value, self.vars[id].ty)?
            };
            let next = self.fresh(&format!("next_{name}"));
            lines.push(format!("let {next}: {} = {};", ty.name(), value.text));
            changes.push(if new {
                self.let_text(name, ty, &Value::new(ty, next))
            } else {
                format!("{name} = {next};")
            });
        }
        lines.extend(changes);
        Ok(lines.join(&format!("\n{pad}")))
    }

    /// A name that the source does not have.
    fn fresh(&self, name: &str) -> String {
        let mut name = name.to_string();
        while self
            .tokens
            .iter()
            .any(|t| matches!(&t.tok, Tok::Word(w) if *w == name))
        {
            name.push('_');
        }
        name
    }

    fn condition(&mut self) -> Parsed<String> {
        let mut value = self.expression()?;
        if value.ty != Ty::Bool {
            return self.refuse("a condition needs a bool, so compare the value with something");
        }
        self.unify(&mut value, Ty::Bool)?;
        Ok(value.condition())
    }

    /// A block without a value.
    fn plain_block(&mut self, level: usize) -> Parsed<String> {
        let body = self.block(level)?;
        match body.value {
            Some(value) if value.ty == Ty::Unit => {
                let pad = "    ".repeat(level);
                Ok(format!("{}{pad}{};\n", body.text, value.text))
            }
            Some(_) => self.refuse("a value that nothing uses"),
            None => Ok(body.text),
        }
    }

    /// An `if`, with its type if it has a value, and whether this value is `bare`.
    fn if_text(&mut self, level: usize) -> Parsed<(String, Option<(Ty, bool)>)> {
        self.bump();
        let condition = self.condition()?;
        let pad = "    ".repeat(level);
        let mut then = self.block(level + 1)?;
        let mut before_else = self.at;
        while self.lang == Lang::Python && matches!(self.tokens[before_else].tok, Tok::Newline) {
            before_else += 1;
        }
        let word = match &self.tokens[before_else].tok {
            Tok::Word(word) => word.clone(),
            _ => String::new(),
        };
        let chained = word == "elif" && self.lang == Lang::Python;
        let mut other = Body {
            text: String::new(),
            value: None,
        };
        let has_else = word == "else" || chained;
        if has_else {
            self.at = before_else;
            if !chained {
                self.bump();
            }
            if chained || (self.lang != Lang::Python && self.is_word("if")) {
                let inner = "    ".repeat(level + 1);
                let (text, ty) = self.nested(3, |p| p.if_text(level + 1))?;
                match ty {
                    Some((ty, bare)) => {
                        let value = Value::new(ty, text);
                        other.value = Some(Value { bare, ..value });
                    }
                    None => other.text = format!("{inner}{text}\n"),
                }
            } else {
                other = self.block(level + 1)?;
            }
        }
        let inner = "    ".repeat(level + 1);
        let mut ty = None;
        match (&mut then.value, &mut other.value) {
            (None, None) => {}
            (Some(a), Some(b)) if a.ty != Ty::Unit => {
                let mut joined = self.join(a, b)?;
                if joined == Ty::Constant {
                    self.open.push(None);
                    joined = Ty::Open(self.open.len() - 1);
                    self.unify(a, joined)?;
                    self.unify(b, joined)?;
                }
                ty = Some((joined, a.bare || b.bare));
                then.text.push_str(&format!("{inner}{}\n", a.text));
                other.text.push_str(&format!("{inner}{}\n", b.text));
            }
            (a, b) => {
                for (value, text) in [(a, &mut then.text), (b, &mut other.text)] {
                    match value {
                        Some(value) if value.ty == Ty::Unit => {
                            text.push_str(&format!("{inner}{};\n", value.text));
                        }
                        Some(_) => return self.refuse("only one side of this `if` has a value"),
                        None => {}
                    }
                }
            }
        }
        let mut text = format!("if {condition} {{\n{}{pad}}}", then.text);
        if has_else {
            text.push_str(&format!(" else {{\n{}{pad}}}", other.text));
        }
        Ok((text, ty))
    }

    fn for_text(&mut self, level: usize) -> Parsed<String> {
        self.bump();
        let pad = "    ".repeat(level);
        if self.lang == Lang::Go && !self.next_is(1, ":=") {
            let condition = match self.is("{") {
                true => "true".into(),
                false => self.condition()?,
            };
            let inner = self.plain_block(level + 1)?;
            return Ok(format!("while {condition} {{\n{inner}{pad}}}"));
        }
        let name = self.name()?;
        if self.lang == Lang::Python && self.find(&name).is_some() {
            return self.refuse(format!("the loop changes `{name}`, use another name"));
        }
        let (mut start, mut end);
        if self.lang == Lang::Go {
            self.bump();
            start = self.expression()?;
            self.new_type(&mut start)?;
            self.expect(";")?;
            let same = self.is_word(&name) && self.next_is(1, "<");
            if !same {
                return self.refuse("only a loop `for i := a; i < b; i++` has an exact form");
            }
            self.bump();
            self.bump();
            // The variable of the loop hides one with its name around the loop.
            self.scopes.push(BTreeMap::new());
            self.declare(&name, start.ty, Role::Loop);
            let own = self.vars.len() - 1;
            end = self.binary_level(level_of(Lang::Go, "<").unwrap_or(0) + 1)?;
            self.scopes.pop();
            if end.reads.contains(&own) {
                return self.refuse("the end of the loop can change while it runs, use `for cond`");
            }
            self.expect(";")?;
            let step = self.is_word(&name) && self.next_is(1, "++");
            if !step {
                return self.refuse("only a loop `for i := a; i < b; i++` has an exact form");
            }
            self.bump();
            self.bump();
        } else {
            if !self.eat_word("in") {
                return self.unexpected();
            }
            if self.lang == Lang::Python {
                if !self.eat_word("range") {
                    return self.refuse("only a loop over `range(...)` has an exact form");
                }
                self.expect("(")?;
                start = Value::constant(0);
                end = self.expression()?;
                if self.eat(",") {
                    start = std::mem::replace(&mut end, Value::constant(0));
                    end = self.expression()?;
                }
                if self.is(",") {
                    return self.refuse("a range with a step has no exact form, use `while`");
                }
                self.expect(")")?;
            } else {
                start = self.binary_level(0)?;
                self.expect("..")?;
                end = self.binary_level(0)?;
            }
        }
        let mut ty = self.join(&mut start, &mut end)?;
        if !ty.is_int() {
            return self.refuse("a loop needs integers");
        }
        if ty == Ty::Constant {
            ty = self.new_type(&mut start)?;
            self.unify(&mut end, ty)?;
        }
        let changes =
            |parser: &Self| -> usize { end.reads.iter().map(|id| parser.vars[*id].changes).sum() };
        let before = changes(self);
        self.scopes.push(BTreeMap::new());
        self.declare(&name, ty, Role::Loop);
        let inner = self.plain_block(level + 1)?;
        self.scopes.pop();
        if self.lang == Lang::Go && (end.calls || changes(self) != before) {
            return self.refuse("the end of the loop can change while it runs, use `for cond`");
        }
        // Two bare numbers would make the variable a u64.
        if self.settled(ty) != Ty::U64 && start.bare && end.bare {
            let first = self.fresh(&format!("first_{name}"));
            let ty = self.type_text(ty, &name);
            return Ok(format!(
                "let {first}: {ty} = {};\n{pad}for {name} in {first}..{} {{\n{inner}{pad}}}",
                start.text, end.text
            ));
        }
        let start = start.text;
        Ok(format!(
            "for {name} in {start}..{} {{\n{inner}{pad}}}",
            end.text
        ))
    }

    // --- Output ---

    fn is_print(&self) -> bool {
        match self.lang {
            Lang::Python => self.is_word("print") && !self.signatures.contains_key("print"),
            Lang::Go => self.is_word("fmt") && self.next_is(1, "."),
            Lang::Rust => self.is_word("println") && self.next_is(1, "!"),
        }
    }

    fn print(&mut self) -> Parsed<String> {
        self.bump();
        match self.lang {
            Lang::Python => {}
            Lang::Go => {
                self.bump();
                if !self.eat_word("Println") {
                    return self.refuse("only `fmt.Println` has an exact form");
                }
            }
            Lang::Rust => {
                self.bump();
            }
        }
        self.expect("(")?;
        let template = match (self.lang, self.peek().clone()) {
            (Lang::Rust, Tok::Text(text)) => {
                self.bump();
                Some(text)
            }
            (Lang::Rust, _) if !self.is(")") => return self.unexpected(),
            _ => None,
        };
        let mut args = Vec::new();
        if template.is_some() && !self.is(")") {
            self.expect(",")?;
        }
        while !self.is(")") {
            let alone = self.next_is(1, ",") || self.next_is(1, ")");
            let literal = match self.peek() {
                Tok::Text(text) if alone => Some(text.clone()),
                _ => None,
            };
            args.push((self.printed()?, literal));
            if !self.eat(",") {
                break;
            }
        }
        self.expect(")")?;
        self.prints.insert(self.function.clone());
        let text = match (template, args.as_slice()) {
            (Some(template), _) => self.template(&template, args)?,
            (None, []) => "\"\"".into(),
            (None, [(one, _)]) => one.clone(),
            _ => return self.refuse("print one value at a time"),
        };
        Ok(format!("Console.print({text});"))
    }

    /// Whether a constant that gets no type has the same value in the i32 of Rust.
    fn untyped_fits(&self, value: &Value) -> bool {
        let (low, high) = value.range;
        self.lang != Lang::Rust
            || value.constant.is_none()
            || (i32::try_from(low).is_ok() && i32::try_from(high).is_ok())
    }

    fn printed(&mut self) -> Parsed<String> {
        let value = self.expression()?;
        if !self.untyped_fits(&value) {
            return self.refuse(
                "this constant is an i32 in Rust, and only 64-bit integers have an exact form",
            );
        }
        match self.settled(value.ty) {
            ty if ty == Ty::Str || ty.is_int() => Ok(value.text),
            ty => self.refuse(format!("the languages print {} differently", ty.name())),
        }
    }

    /// The text of `println!`. An argument that is only a string comes with its value.
    fn template(&mut self, template: &str, args: Vec<(String, Option<String>)>) -> Parsed<String> {
        let mut out = String::new();
        let mut args = args.into_iter();
        let mut rest = template;
        let mut plain = true;
        while let Some(at) = rest.find(['{', '}']) {
            out.push_str(&rest[..at]);
            let tail = &rest[at..];
            if let Some(brace) = ["{{", "}}"].into_iter().find(|b| tail.starts_with(b)) {
                out.push_str(brace);
                rest = &tail[2..];
                continue;
            }
            let end = tail.find('}').filter(|_| tail.starts_with('{'));
            let Some(end) = end else {
                return self.refuse("this text of `println!` is not complete");
            };
            let value = match &tail[1..end] {
                "" => match args.next() {
                    Some((_, Some(text))) => {
                        out.push_str(&text.replace('{', "{{").replace('}', "}}"));
                        rest = &tail[end + 1..];
                        continue;
                    }
                    Some((value, None)) if value.contains(['{', '}']) => {
                        return self.refuse("give this value a name in front of `println!`");
                    }
                    Some((value, None)) => value,
                    None => return self.refuse("`println!` has too few values"),
                },
                name if is_valid_ident(name) => {
                    let id = self.variable(name)?;
                    let ty = self.settled(self.vars[id].ty);
                    if ty != Ty::Str && !ty.is_int() {
                        return self
                            .refuse(format!("the languages print {} differently", ty.name()));
                    }
                    name.to_string()
                }
                _ => return self.refuse("a format in `{...}` has no exact form"),
            };
            plain = false;
            out.push_str(&format!("{{{value}}}"));
            rest = &tail[end + 1..];
        }
        out.push_str(rest);
        if args.next().is_some() {
            return self.refuse("`println!` has too many values");
        }
        Ok(if plain {
            quote(&out.replace("{{", "{").replace("}}", "}"))
        } else {
            format!("f{}", quote(&out))
        })
    }

    // --- Expressions ---

    fn expression(&mut self) -> Parsed<Value> {
        self.nested(2, |p| p.binary_level(0))
    }

    fn binary_level(&mut self, lowest: u8) -> Parsed<Value> {
        let outer = std::mem::take(&mut self.height);
        let value = self.operators(lowest)?;
        self.height = self.height.max(outer);
        Ok(value)
    }

    fn operators(&mut self, lowest: u8) -> Parsed<Value> {
        let mut lhs = self.unary(lowest)?;
        let mut compared = false;
        loop {
            let op: &'static str = match self.peek() {
                Tok::Op(op) => op,
                Tok::Word(word) if self.lang == Lang::Python && word == "and" => "&&",
                Tok::Word(word) if self.lang == Lang::Python && word == "or" => "||",
                _ => return Ok(lhs),
            };
            let python = self.lang == Lang::Python;
            if python && matches!(self.peek(), Tok::Op("&&" | "||")) {
                return self.unexpected();
            }
            let Some(level) = level_of(self.lang, op).filter(|level| *level >= lowest) else {
                return Ok(lhs);
            };
            let compares = matches!(op, "==" | "!=" | "<" | "<=" | ">" | ">=");
            if compares && compared {
                return self.refuse("a chain of comparisons has no exact form, use two of them");
            }
            compared = compares;
            self.bump();
            let rhs = self.binary_level(level + 1)?;
            let longer = lhs.chain.is_some() && lhs.chain == Chain::of(op);
            lhs = self.binary(op, lhs, rhs)?;
            match lhs.constant {
                Some(_) => self.height = 0,
                None => self.grow(if longer { 1 } else { 2 })?,
            }
        }
    }

    fn unary(&mut self, lowest: u8) -> Parsed<Value> {
        let python = self.lang == Lang::Python;
        let not = match python {
            true => self.is_word("not"),
            false => self.is("!"),
        };
        if not {
            // `not a == b` is `not (a == b)` in Python only.
            let level = match python {
                true => level_of(Lang::Python, "==").unwrap_or(0),
                false => u8::MAX,
            };
            if python && lowest > level {
                return self.unexpected();
            }
            self.bump();
            let mut value = match python {
                true => {
                    if self.is_word("not") {
                        self.nested(2, |p| p.unary(level))?
                    } else {
                        self.nested(2, |p| p.binary_level(level))?
                    }
                }
                false => self.nested(2, |p| p.unary(level))?,
            };
            if value.ty != Ty::Bool {
                return self.refuse("`not` of a number has no exact form");
            }
            self.unify(&mut value, Ty::Bool)?;
            return Ok(Value::new(Ty::Bool, format!("(!{})", value.text)).with(&[&value]));
        }
        if self.eat("-") {
            let mut value = self.nested(2, |p| p.unary(u8::MAX))?;
            if let Some(constant) = value.constant {
                let mut negative = Value::constant(-constant);
                // `-9223372036854775808` is one number.
                if value.range != (constant, constant) {
                    let (low, high) = value.range;
                    negative.range = (low.min(-constant), high.max(-constant));
                }
                return Ok(negative);
            }
            if self.settled(value.ty) == Ty::F64 {
                value.text = format!("(-{})", value.text);
                value.chain = None;
                return Ok(value);
            }
            let mut ty = self.settled(value.ty);
            match ty {
                Ty::Open(_) => self.has_to_fit(-1, ty)?,
                _ => ty = self.unify(&mut value, Ty::I64)?,
            }
            let text = match self.lang {
                _ if value.bare => return self.unnamed(),
                Lang::Go => format!("(0 -% {})", value.text),
                _ => format!("(0 - {})", value.text),
            };
            return Ok(Value::new(ty, text).with(&[&value]));
        }
        self.primary()
    }

    /// Refuse an operation on numbers that nothing makes signed.
    fn unnamed<T>(&self) -> Parsed<T> {
        self.refuse("give this number a name first, with its type")
    }

    /// `/` or `%` of two i64 in Rust, which stops where the result has more than 64 bits.
    fn divide(&mut self, op: &str, lhs: &str, rhs: &str) -> String {
        let (name, special) = match op {
            "/" => ("div_i64", "0 - a"),
            _ => ("rem_i64", "(0 - a) % 1"),
        };
        let name = self.fresh(name);
        let text = format!(
            "fn {name}(a: i64, b: i64) -> i64 {{\n    if b == -1 {{\n        return {special};\n    }}\n    a {op} b\n}}\n\n"
        );
        self.helpers.insert(name.clone(), text);
        format!("{name}({lhs}, {rhs})")
    }

    fn read(&mut self, id: usize) -> Value {
        Value {
            reads: vec![id],
            ..Value::new(self.vars[id].ty, self.vars[id].name.clone())
        }
    }

    fn primary(&mut self) -> Parsed<Value> {
        let value = match self.peek().clone() {
            Tok::Int(value) => {
                self.bump();
                Value::constant(value)
            }
            Tok::Float(value) => {
                self.bump();
                let text = value.to_string();
                let text = match text.contains('.') {
                    true => text,
                    false => format!("{text}.0"),
                };
                Value {
                    untyped_float: self.lang == Lang::Go,
                    ..Value::new(Ty::F64, text)
                }
            }
            Tok::Text(text) => {
                self.bump();
                Value::new(Ty::Str, quote(&text))
            }
            Tok::Op("(") => {
                self.bump();
                let value = self.expression()?;
                self.expect(")")?;
                value
            }
            Tok::Word(word) => match (self.lang, word.as_str()) {
                (Lang::Python, "True") | (Lang::Go | Lang::Rust, "true") => {
                    self.bump();
                    Value::new(Ty::Bool, "true")
                }
                (Lang::Python, "False") | (Lang::Go | Lang::Rust, "false") => {
                    self.bump();
                    Value::new(Ty::Bool, "false")
                }
                (Lang::Rust, "if") => {
                    let (text, ty) = self.if_text(1)?;
                    match ty {
                        Some((ty, bare)) => Value {
                            calls: true,
                            bare,
                            ..Value::new(ty, format!("({text})"))
                        },
                        None => return self.refuse("this `if` has no value"),
                    }
                }
                (Lang::Go, "int" | "int64" | "uint" | "uint64" | "float64")
                    if self.next_is(1, "(") =>
                {
                    let ty = self.ty()?;
                    self.bump();
                    let mut value = self.expression()?;
                    self.expect(")")?;
                    self.unify(&mut value, ty)?;
                    // Its type is fixed from here on, also for a constant.
                    value.constant = None;
                    value.untyped_float = false;
                    value
                }
                _ if self.next_is(1, "(") => self.call()?,
                _ => {
                    let id = self.variable(&word)?;
                    self.bump();
                    self.read(id)
                }
            },
            _ => return self.unexpected(),
        };
        match self.peek() {
            Tok::Op("." | "[" | "(" | "?" | "::") => self.unexpected(),
            Tok::Text(_) => self.unexpected(),
            _ => Ok(value),
        }
    }

    fn call(&mut self) -> Parsed<Value> {
        let name = self.name()?;
        let Some(signature) = self.signatures.get(&name).cloned() else {
            return self.refuse(format!("`{name}` is not a function of this file"));
        };
        self.bump();
        let mut args: Vec<Value> = Vec::new();
        while !self.is(")") {
            let mut value = self.expression()?;
            if let Some((_, ty)) = signature.params.get(args.len()) {
                self.unify(&mut value, *ty)?;
            }
            args.push(value);
            if !self.eat(",") {
                break;
            }
        }
        self.expect(")")?;
        if args.len() != signature.params.len() {
            return self.refuse(format!(
                "`{name}` takes {} values, not {}",
                signature.params.len(),
                args.len()
            ));
        }
        self.calls.push((self.function.clone(), name.clone()));
        let texts: Vec<&str> = args.iter().map(|a| a.text.as_str()).collect();
        let parts: Vec<&Value> = args.iter().collect();
        let call = Value::new(signature.ret, format!("{name}({})", texts.join(", ")));
        Ok(Value {
            calls: true,
            ..call.with(&parts)
        })
    }

    fn binary(&mut self, op: &str, mut lhs: Value, mut rhs: Value) -> Parsed<Value> {
        // Rounding before a constant-only operation can change even equality.
        // With a typed operand Go rounds the other operand before the operation.
        if (lhs.untyped_float && (rhs.untyped_float || rhs.constant.is_some()))
            || (rhs.untyped_float && lhs.constant.is_some())
        {
            return self.refuse("Go floating-point constant expression has no guaranteed exact f64 translation. Evaluate it in Go or use an explicitly typed float64 operand");
        }
        if let (Some(a), Some(b)) = (lhs.constant, rhs.constant) {
            let low = lhs.range.0.min(rhs.range.0);
            let high = lhs.range.1.max(rhs.range.1);
            let narrow = self.untyped_fits(&lhs) && self.untyped_fits(&rhs);
            // The count of a shift never gets the type of the result.
            let known = !matches!(op, "<<" | ">>") || self.untyped_fits(&rhs);
            return match fold(self.lang, op, a, b) {
                Some(Ok(value)) if known => Ok(Value {
                    range: (low.min(value), high.max(value)),
                    ..Value::constant(value)
                }),
                Some(Err(value)) if narrow => Ok(Value::new(Ty::Bool, value.to_string())),
                _ => self.refuse(format!("`{a} {op} {b}` has no exact form")),
            };
        }
        let python = self.lang == Lang::Python;
        if matches!(op, "<<" | ">>") {
            let count = rhs.constant.filter(|count| (0..64).contains(count));
            let known = lhs.ty.is_int() && self.untyped_fits(&rhs);
            let Some(count) = count.filter(|_| known) else {
                return self.refuse("a shift has an exact form only by a constant from 0 to 63");
            };
            if lhs.bare && self.settled(lhs.ty) != Ty::U64 {
                return self.unnamed();
            }
            if python && op == "<<" {
                // Python keeps the bits that a shift moves out. The product stops there.
                let text = format!("({} * {})", lhs.text, 1i128 << count);
                return Ok(Value::new(lhs.ty, text).with(&[&lhs]));
            }
            return Ok(Value::new(lhs.ty, format!("({} {op} {count})", lhs.text)).with(&[&lhs]));
        }
        let chain = Chain::of(op);
        let ty = self.join(&mut lhs, &mut rhs)?;
        if lhs.bare && rhs.bare && ty != Ty::U64 {
            return self.unnamed();
        }
        if self.lang == Lang::Rust && matches!(op, "/" | "%") && ty.is_int() && ty != Ty::U64 {
            if ty != Ty::I64 {
                return self.unnamed();
            }
            if rhs.constant.is_none_or(|divisor| divisor == -1) {
                let text = self.divide(op, &lhs.text, &rhs.text);
                return Ok(Value::new(ty, text).with(&[&lhs, &rhs]));
            }
        }
        let (result, op) = match op {
            "&&" | "||" if ty == Ty::Bool => (Ty::Bool, op),
            "==" | "!=" if ty != Ty::Unit => (Ty::Bool, op),
            "<" | "<=" | ">" | ">=" if ty.is_int() || ty == Ty::F64 => (Ty::Bool, op),
            "&" | "|" | "^" if ty.is_int() => (ty, op),
            "+" | "-" | "*" if ty == Ty::F64 => (ty, op),
            "+" if ty.is_int() && self.lang == Lang::Go => (ty, "+%"),
            "-" if ty.is_int() && self.lang == Lang::Go => (ty, "-%"),
            "*" if ty.is_int() && self.lang == Lang::Go => (ty, "*%"),
            "+" | "-" | "*" if ty.is_int() => (ty, op),
            "//" if ty.is_int() => (ty, "/"),
            "%" if ty.is_int() => (ty, op),
            "/" if ty.is_int() && !python => (ty, op),
            "/" if ty == Ty::F64 => {
                let nonzero = rhs.text.parse::<f64>().is_ok_and(|divisor| divisor != 0.0);
                if python && !nonzero {
                    return self.refuse(
                        "Python stops at a division by zero, so only a constant divisor has an exact form",
                    );
                }
                (ty, op)
            }
            "/" if python && ty.is_int() => {
                return self.refuse("`/` of two integers is a float, use `//`");
            }
            _ => {
                return self.refuse(format!("`{op}` of {} has no exact form", ty.name()));
            }
        };
        let left = match chain.is_some() && lhs.chain == chain {
            true => &lhs.text[1..lhs.text.len() - 1],
            false => &lhs.text,
        };
        let value = Value::new(result, format!("({left} {op} {})", rhs.text));
        Ok(Value { chain, ..value }.with(&[&lhs, &rhs]))
    }
}

/// The body of a function with its value at the end for a last `return value;`.
fn without_last_return(text: String) -> String {
    let (before, last) = match text.trim_end().rsplit_once('\n') {
        Some((before, last)) => (format!("{before}\n"), last),
        None => (String::new(), text.trim_end()),
    };
    let value = last
        .strip_prefix("    return")
        .and_then(|end| end.strip_suffix(';'));
    match value {
        Some("") => before,
        Some(value) => format!("{before}    {}\n", value.trim_start()),
        None => text,
    }
}

/// `x = value;`, or `x += y;` for a value `(x + y)`. `y` is one operand, so it has no space outside
/// its brackets.
fn assignment(name: &str, value: &str) -> String {
    let change = value
        .strip_prefix('(')
        .and_then(|text| {
            text.strip_suffix(')')?
                .strip_prefix(name)?
                .strip_prefix(' ')
        })
        .and_then(|text| text.split_once(' '))
        .filter(|(op, _)| {
            let ops = [
                "+", "-", "*", "/", "%", "+%", "-%", "*%", "&", "|", "^", "<<", ">>",
            ];
            ops.contains(op)
        });
    let Some((op, operand)) = change else {
        return format!("{name} = {value};");
    };
    let mut depth = 0usize;
    for c in operand.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ' ' | '"' if depth == 0 => return format!("{name} = {value};"),
            _ => {}
        }
    }
    format!("{name} {op}= {operand};")
}

fn fits(number: i128, ty: Ty, line: usize) -> Parsed<()> {
    let fits = match ty {
        Ty::I64 => i64::try_from(number).is_ok(),
        Ty::U64 => u64::try_from(number).is_ok(),
        Ty::Open(_) => {
            return Err(format!(
                "line {line}: a number here is an i32 in Rust, and only 64-bit integers have an exact form"
            ));
        }
        _ => true,
    };
    match fits {
        true => Ok(()),
        false => Err(format!(
            "line {line}: {number} does not fit in {}",
            ty.name()
        )),
    }
}

/// How tightly an operator binds, higher is tighter.
fn level_of(lang: Lang, op: &str) -> Option<u8> {
    let level = match (lang, op) {
        (_, "||") => 1,
        (_, "&&") => 2,
        (_, "==" | "!=" | "<" | "<=" | ">" | ">=") => 3,
        (Lang::Go, "+" | "-" | "|" | "^") => 7,
        (Lang::Go, "*" | "/" | "%" | "<<" | ">>" | "&" | "&^") => 8,
        (_, "|") => 4,
        (_, "^") => 5,
        (_, "&") => 6,
        (_, "<<" | ">>") => 7,
        (_, "+" | "-") => 8,
        (_, "*" | "/" | "%" | "//") => 9,
        _ => return None,
    };
    Some(level)
}

/// The value of an operation on two constants: an integer, or a bool as the error.
fn fold(lang: Lang, op: &str, a: i128, b: i128) -> Option<Result<i128, bool>> {
    let floors = lang == Lang::Python;
    let value = match op {
        "==" => return Some(Err(a == b)),
        "!=" => return Some(Err(a != b)),
        "<" => return Some(Err(a < b)),
        "<=" => return Some(Err(a <= b)),
        ">" => return Some(Err(a > b)),
        ">=" => return Some(Err(a >= b)),
        "+" => a.checked_add(b)?,
        "-" => a.checked_sub(b)?,
        "*" => a.checked_mul(b)?,
        "/" if floors => return None,
        "/" => a.checked_div(b)?,
        "//" if a >= 0 && b > 0 => a / b,
        "%" if floors && (a < 0 || b <= 0) => return None,
        "%" => a.checked_rem(b)?,
        "&" => a & b,
        "|" => a | b,
        "^" => a ^ b,
        "<<" if (0..64).contains(&b) => a.checked_mul(1 << b)?,
        ">>" if (0..64).contains(&b) => a >> b,
        _ => return None,
    };
    (i64::MIN as i128..=u64::MAX as i128)
        .contains(&value)
        .then_some(Ok(value))
}
