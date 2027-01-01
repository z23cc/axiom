use crate::ast::{BinOp, Span};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    // Keywords
    Module,
    Import,
    Struct,
    Table,
    Durable,
    Typestate,
    Enum,
    Effect,
    Handle,
    With,
    Test,
    Extern,
    Fn,
    Reactive,
    Let,
    Mut,
    Take,
    Uses,
    Fails,
    Requires,
    Ensures,
    Invariant,
    Old,
    If,
    Else,
    While,
    For,
    In,
    Break,
    Continue,
    Match,
    Return,
    Fail,
    Audit,
    Declassify,
    Sanitize,
    True,
    False,

    // Tier annotations (@server, @client, @edge, @gpu)
    AtIdent(String),

    // Literals & Identifiers
    Ident(String),
    Int(i128),
    Float(u64),
    Str(String),

    // Delimiters & Punctuation
    LParen,
    RParen,
    LBrace,
    RBrace,
    Hash,
    LBracket,
    RBracket,
    Comma,
    Colon,
    ColonColon, // ::
    Semi,
    Dot,
    DotDot,   // ..
    DotDotEq, // ..=
    Arrow,    // ->
    FatArrow, // =>
    Pipe,     // |
    Question, // ?
    Underscore,

    // Operators
    Plus,
    Minus,
    Star,
    PlusPct,
    MinusPct,
    StarPct,
    Slash,
    Percent,
    Eq,
    PlusEq,
    MinusEq,
    /// Every other compound assignment, such as `*=`.
    OpEq(BinOp),
    EqEq,
    BangEq,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Amp,
    Caret,
    Shl,
    Shr,
    Bang,

    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct LexError {
    pub message: String,
    pub span: Span,
}

/// What to write for a character between single quotes, which `rest` starts with.
fn quoted_byte(rest: &str) -> String {
    let Some((name, _)) = rest.strip_prefix('\'').and_then(|s| s.split_once('\'')) else {
        return String::new();
    };
    let byte = match name.as_bytes() {
        [b'\\'] => b'\'',
        [byte] => *byte,
        [b'\\', b'n'] => b'\n',
        [b'\\', b't'] => b'\t',
        [b'\\', b'r'] => b'\r',
        [b'\\', b'0'] => 0,
        [b'\\', b'\\'] => b'\\',
        _ => return ": a text stands between double quotes".into(),
    };
    format!(": write the byte of `{name}` as the number {byte}")
}

pub fn tokenize(src: &str) -> Result<Vec<Token>, LexError> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut col = 1usize;
    let mut tokens = Vec::new();

    while i < len {
        let ch = src[i..].chars().next().unwrap();

        // Whitespace
        if ch == ' ' || ch == '\t' || ch == '\r' {
            i += 1;
            col += 1;
            continue;
        }
        if ch == '\n' {
            i += 1;
            line += 1;
            col = 1;
            continue;
        }

        // Line comments
        if ch == '/' && i + 1 < len && bytes[i + 1] == b'/' {
            let comment = src[i..].lines().next().unwrap_or_default();
            if let Some(offset) = comment.find(['\r', '\u{2028}', '\u{2029}']) {
                let separator = comment[offset..].chars().next().unwrap();
                return Err(LexError {
                    message: "use LF or CRLF to end a line comment".into(),
                    span: Span {
                        line,
                        col: col + comment[..offset].chars().count(),
                        start: i + offset,
                        end: i + offset + separator.len_utf8(),
                    },
                });
            }
            i += comment.len();
            col += comment.chars().count();
            continue;
        }

        // Block comments
        if ch == '/' && i + 1 < len && bytes[i + 1] == b'*' {
            let Some(size) = src[i + 2..].find("*/") else {
                return Err(LexError {
                    message: "unterminated block comment".into(),
                    span: Span {
                        line,
                        col,
                        start: i,
                        end: len,
                    },
                });
            };
            let end = i + 2 + size + 2;
            let text = &src[i..end];
            if let Some(last) = text.rfind('\n') {
                line += text.matches('\n').count();
                col = 1 + text[last + 1..].chars().count();
            } else {
                col += text.chars().count();
            }
            i = end;
            continue;
        }

        let start = i;
        let start_line = line;
        let start_col = col;

        // @tier annotation
        if ch == '@' {
            i += 1;
            col += 1;
            let ident_start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
                col += 1;
            }
            let name = src[ident_start..i].to_string();
            if name.is_empty() {
                return Err(LexError {
                    message: "expected annotation name after '@'".into(),
                    span: Span {
                        line: start_line,
                        col: start_col,
                        start,
                        end: i,
                    },
                });
            }
            tokens.push(Token {
                kind: TokenKind::AtIdent(name),
                span: Span {
                    line: start_line,
                    col: start_col,
                    start,
                    end: i,
                },
            });
            continue;
        }

        // String literal
        if ch == '"' {
            i += 1;
            col += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < len {
                let c = src[i..].chars().next().unwrap();
                let clen = c.len_utf8();
                if c == '"' {
                    i += clen;
                    col += 1;
                    closed = true;
                    break;
                }
                if c == '\0' {
                    return Err(LexError {
                        message: "a string literal cannot contain a NUL byte".into(),
                        span: Span {
                            line,
                            col,
                            start: i,
                            end: i + clen,
                        },
                    });
                }
                if c == '\\' {
                    let Some(escaped) = src[i + 1..].chars().next() else {
                        break;
                    };
                    s.push(match escaped {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        '"' | '\\' => escaped,
                        _ => {
                            return Err(LexError {
                                message: format!(
                                    "unknown escape `\\{escaped}` in a string: use \\n, \\t, \\r, \\\" or \\\\"
                                ),
                                span: Span {
                                    line,
                                    col,
                                    start: i,
                                    end: i + 1 + escaped.len_utf8(),
                                },
                            });
                        }
                    });
                    i += 2;
                    col += 2;
                } else {
                    if c == '\n' {
                        line += 1;
                        col = 1;
                    } else {
                        col += 1;
                    }
                    s.push(c);
                    i += clen;
                }
            }
            if !closed {
                return Err(LexError {
                    message: "unterminated string literal".into(),
                    span: Span {
                        line: start_line,
                        col: start_col,
                        start,
                        end: i,
                    },
                });
            }
            tokens.push(Token {
                kind: TokenKind::Str(s),
                span: Span {
                    line: start_line,
                    col: start_col,
                    start,
                    end: i,
                },
            });
            continue;
        }

        // Numeric literals
        if ch.is_ascii_digit() {
            let radix = match bytes.get(i..i + 2) {
                Some([b'0', b'x' | b'X']) => 16,
                Some([b'0', b'b' | b'B']) => 2,
                Some([b'0', b'o' | b'O']) => 8,
                _ => 10,
            };
            if radix != 10 {
                i += 2;
            }
            let body = i;
            let mut float = false;
            let span = |end| Span {
                line,
                col,
                start,
                end,
            };
            while i < len {
                let c = bytes[i] as char;
                if c == '_' {
                    if i == body
                        || !bytes
                            .get(i + 1)
                            .is_some_and(|&b| (b as char).is_digit(radix))
                    {
                        return Err(LexError {
                            message: "place '_' between two digits of the same number".into(),
                            span: span(i + 1),
                        });
                    }
                } else if c == '.'
                    && radix == 10
                    && !float
                    && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
                    && !tokens.last().is_some_and(|t| t.kind == TokenKind::Dot)
                {
                    float = true;
                } else if !c.is_digit(radix) {
                    if radix != 10 && c.is_ascii_alphanumeric() {
                        return Err(LexError {
                            message: format!("invalid digit '{c}' in base-{radix} integer literal"),
                            span: span(i + 1),
                        });
                    }
                    break;
                }
                i += 1;
            }
            let span = span(i);
            if body == i {
                return Err(LexError {
                    message: format!(
                        "expected digits after '{}' literal prefix",
                        &src[start..body]
                    ),
                    span,
                });
            }
            let raw = &src[body..i];
            let cleaned;
            let digits = if raw.contains('_') {
                cleaned = raw.replace('_', "");
                cleaned.as_str()
            } else {
                raw
            };
            let kind = if float {
                let value = digits
                    .parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .ok_or_else(|| LexError {
                        message: "expected a finite float literal".into(),
                        span,
                    })?;
                TokenKind::Float(value.to_bits())
            } else {
                // Only digits remain, so this fails for no other reason. A `-` is a token of its
                // own, and the type checker knows the smaller range of an `i64`.
                let value = u64::from_str_radix(digits, radix).map_err(|_| LexError {
                    message: format!(
                        "integer literal '{}' does not fit in u64, whose largest value is {} (U64.MAX)",
                        &src[start..i],
                        u64::MAX
                    ),
                    span,
                })?;
                TokenKind::Int(value.into())
            };
            tokens.push(Token { kind, span });
            col += i - start;
            continue;
        }

        // Identifiers & Keywords
        if ch.is_ascii_alphabetic() || ch == '_' {
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
                col += 1;
            }
            let text = &src[start..i];
            let kind = match text {
                "module" => TokenKind::Module,
                "import" => TokenKind::Import,
                "struct" => TokenKind::Struct,
                "table" => TokenKind::Table,
                "durable" => TokenKind::Durable,
                "typestate" => TokenKind::Typestate,
                "enum" => TokenKind::Enum,
                "effect" => TokenKind::Effect,
                "handle" => TokenKind::Handle,
                "with" => TokenKind::With,
                "test" => TokenKind::Test,
                "extern" => TokenKind::Extern,
                "fn" => TokenKind::Fn,
                "reactive" => TokenKind::Reactive,
                "let" => TokenKind::Let,
                "mut" => TokenKind::Mut,
                "take" => TokenKind::Take,
                "uses" => TokenKind::Uses,
                "fails" => TokenKind::Fails,
                "requires" => TokenKind::Requires,
                "ensures" => TokenKind::Ensures,
                "invariant" => TokenKind::Invariant,
                "old" => TokenKind::Old,
                "if" => TokenKind::If,
                "else" => TokenKind::Else,
                "while" => TokenKind::While,
                "for" => TokenKind::For,
                "in" => TokenKind::In,
                "break" => TokenKind::Break,
                "continue" => TokenKind::Continue,
                "match" => TokenKind::Match,
                "return" => TokenKind::Return,
                "fail" => TokenKind::Fail,
                "audit" => TokenKind::Audit,
                "declassify" => TokenKind::Declassify,
                "sanitize" => TokenKind::Sanitize,
                "true" => TokenKind::True,
                "false" => TokenKind::False,
                "_" => TokenKind::Underscore,
                _ => TokenKind::Ident(text.to_string()),
            };
            tokens.push(Token {
                kind,
                span: Span {
                    line: start_line,
                    col: start_col,
                    start,
                    end: i,
                },
            });
            continue;
        }

        // Three-character operators
        let wide = match bytes.get(i..i + 3) {
            Some(b"+%=") => Some(BinOp::WrapAdd),
            Some(b"-%=") => Some(BinOp::WrapSub),
            Some(b"*%=") => Some(BinOp::WrapMul),
            Some(b"<<=") => Some(BinOp::Shl),
            Some(b">>=") => Some(BinOp::Shr),
            _ => None,
        };
        if let Some(op) = wide {
            i += 3;
            col += 3;
            tokens.push(Token {
                kind: TokenKind::OpEq(op),
                span: Span {
                    line: start_line,
                    col: start_col,
                    start,
                    end: i,
                },
            });
            continue;
        }
        if ch == '.' && i + 2 < len && bytes[i + 1] == b'.' && bytes[i + 2] == b'=' {
            i += 3;
            col += 3;
            tokens.push(Token {
                kind: TokenKind::DotDotEq,
                span: Span {
                    line: start_line,
                    col: start_col,
                    start,
                    end: i,
                },
            });
            continue;
        }

        // Two-character operators
        let next = if i + 1 < len {
            Some(bytes[i + 1] as char)
        } else {
            None
        };
        let two_char = match (ch, next) {
            ('-', Some('-')) | ('+', Some('+')) => {
                let message = if ch == '-' {
                    "no `--` operator: use `x -= 1` to decrement, `-(-x)` for double negation or `a - (-b)` for subtraction"
                } else {
                    "no `++` operator: use `x += 1` to increment"
                };
                return Err(LexError {
                    message: message.into(),
                    span: Span {
                        line,
                        col,
                        start,
                        end: start + 2,
                    },
                });
            }
            (':', Some(':')) => Some(TokenKind::ColonColon),
            ('-', Some('>')) => Some(TokenKind::Arrow),
            ('=', Some('>')) => Some(TokenKind::FatArrow),
            ('=', Some('=')) => Some(TokenKind::EqEq),
            ('!', Some('=')) => Some(TokenKind::BangEq),
            ('<', Some('=')) => Some(TokenKind::Le),
            ('>', Some('=')) => Some(TokenKind::Ge),
            ('<', Some('<')) => Some(TokenKind::Shl),
            ('>', Some('>')) => Some(TokenKind::Shr),
            ('&', Some('&')) => Some(TokenKind::AndAnd),
            ('|', Some('|')) => Some(TokenKind::OrOr),
            ('+', Some('=')) => Some(TokenKind::PlusEq),
            ('-', Some('=')) => Some(TokenKind::MinusEq),
            ('*', Some('=')) => Some(TokenKind::OpEq(BinOp::Mul)),
            ('/', Some('=')) => Some(TokenKind::OpEq(BinOp::Div)),
            ('%', Some('=')) => Some(TokenKind::OpEq(BinOp::Mod)),
            ('&', Some('=')) => Some(TokenKind::OpEq(BinOp::BitAnd)),
            ('|', Some('=')) => Some(TokenKind::OpEq(BinOp::BitOr)),
            ('^', Some('=')) => Some(TokenKind::OpEq(BinOp::BitXor)),
            ('+', Some('%')) => Some(TokenKind::PlusPct),
            ('-', Some('%')) => Some(TokenKind::MinusPct),
            ('*', Some('%')) => Some(TokenKind::StarPct),
            ('.', Some('.')) => Some(TokenKind::DotDot),
            _ => None,
        };
        if let Some(kind) = two_char {
            i += 2;
            col += 2;
            tokens.push(Token {
                kind,
                span: Span {
                    line: start_line,
                    col: start_col,
                    start,
                    end: i,
                },
            });
            continue;
        }

        // Single-character punctuation & operators
        let single = match ch {
            '(' => Some(TokenKind::LParen),
            ')' => Some(TokenKind::RParen),
            '{' => Some(TokenKind::LBrace),
            '}' => Some(TokenKind::RBrace),
            '#' => Some(TokenKind::Hash),
            '[' => Some(TokenKind::LBracket),
            ']' => Some(TokenKind::RBracket),
            ',' => Some(TokenKind::Comma),
            ':' => Some(TokenKind::Colon),
            ';' => Some(TokenKind::Semi),
            '.' => Some(TokenKind::Dot),
            '|' => Some(TokenKind::Pipe),
            '&' => Some(TokenKind::Amp),
            '^' => Some(TokenKind::Caret),
            '?' => Some(TokenKind::Question),
            '+' => Some(TokenKind::Plus),
            '-' => Some(TokenKind::Minus),
            '*' => Some(TokenKind::Star),
            '/' => Some(TokenKind::Slash),
            '%' => Some(TokenKind::Percent),
            '=' => Some(TokenKind::Eq),
            '<' => Some(TokenKind::Lt),
            '>' => Some(TokenKind::Gt),
            '!' => Some(TokenKind::Bang),
            _ => None,
        };

        if let Some(kind) = single {
            i += 1;
            col += 1;
            tokens.push(Token {
                kind,
                span: Span {
                    line: start_line,
                    col: start_col,
                    start,
                    end: i,
                },
            });
            continue;
        }

        return Err(LexError {
            message: format!("unexpected character '{ch}'{}", quoted_byte(&src[i..])),
            span: Span {
                line: start_line,
                col: start_col,
                start,
                end: i + ch.len_utf8(),
            },
        });
    }

    tokens.push(Token {
        kind: TokenKind::Eof,
        span: Span {
            line,
            col,
            start: len,
            end: len,
        },
    });
    Ok(tokens)
}

/// Index of the closing brace in decoded text, or the length if it is missing.
pub(crate) fn interpolation_end(chars: &[char], i: usize) -> usize {
    scan_interpolation(chars, i, |_| {})
}

pub(crate) fn scan_interpolation(
    chars: &[char],
    mut i: usize,
    mut line_comment_end: impl FnMut(usize),
) -> usize {
    // Only braces in code delimit the hole. Leave all characters in
    // place for the inner lexer, including escapes and comments.
    enum Mode {
        Code,
        Quoted,
        LineComment,
        BlockComment,
    }
    let mut mode = Mode::Code;
    let mut depth = 0usize;
    while i < chars.len() {
        match (&mode, chars[i], chars.get(i + 1)) {
            (Mode::Code, '}', _) if depth == 0 => break,
            (Mode::Code, '}', _) => depth -= 1,
            (Mode::Code, '{', _) => depth += 1,
            (Mode::Code, '"', _) => mode = Mode::Quoted,
            (Mode::Quoted, '\\', Some(_)) => i += 1,
            (Mode::Quoted, '"', _) => mode = Mode::Code,
            (Mode::Code, '/', Some('/')) => {
                mode = Mode::LineComment;
                i += 1;
            }
            (Mode::LineComment, '\n', _) => {
                line_comment_end(i);
                mode = Mode::Code;
            }
            (Mode::Code, '/', Some('*')) => {
                mode = Mode::BlockComment;
                i += 1;
            }
            (Mode::BlockComment, '*', Some('/')) => {
                mode = Mode::Code;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    i
}
