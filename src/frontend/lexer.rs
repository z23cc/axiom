use crate::ast::Span;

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
    StarEq,
    SlashEq,
    PlusPctEq,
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

        // Integer or Float literal (supports 0x hex, 0b binary, 0o octal, underscores like 1_000_000, and 3.14)
        if ch.is_ascii_digit() {
            if ch == '0'
                && i + 1 < len
                && matches!(bytes[i + 1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
            {
                let prefix = bytes[i + 1] as char;
                let radix = match prefix {
                    'x' | 'X' => 16,
                    'b' | 'B' => 2,
                    _ => 8,
                };
                i += 2;
                col += 2;
                let mut digits = String::new();
                while i < len {
                    let b = bytes[i];
                    if b == b'_' {
                        i += 1;
                        col += 1;
                        continue;
                    }
                    let valid = match radix {
                        16 => b.is_ascii_hexdigit(),
                        2 => b == b'0' || b == b'1',
                        _ => (b'0'..=b'7').contains(&b),
                    };
                    if valid {
                        digits.push(b as char);
                        i += 1;
                        col += 1;
                    } else {
                        break;
                    }
                }
                if digits.is_empty() {
                    return Err(LexError {
                        message: format!("expected digits after '0{}' literal prefix", prefix),
                        span: Span {
                            line: start_line,
                            col: start_col,
                            start,
                            end: i,
                        },
                    });
                }
                let val = i128::from_str_radix(&digits, radix).map_err(|_| LexError {
                    message: format!(
                        "invalid base-{} integer literal '0{}{}'",
                        radix, prefix, digits
                    ),
                    span: Span {
                        line: start_line,
                        col: start_col,
                        start,
                        end: i,
                    },
                })?;
                tokens.push(Token {
                    kind: TokenKind::Int(val),
                    span: Span {
                        line: start_line,
                        col: start_col,
                        start,
                        end: i,
                    },
                });
                continue;
            }
            let mut num_str = String::new();
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                if bytes[i] != b'_' {
                    num_str.push(bytes[i] as char);
                }
                i += 1;
                col += 1;
            }
            let prev_is_dot = tokens.last().is_some_and(|t| t.kind == TokenKind::Dot);
            if !prev_is_dot && i + 1 < len && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                num_str.push('.');
                i += 1;
                col += 1;
                while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    if bytes[i] != b'_' {
                        num_str.push(bytes[i] as char);
                    }
                    i += 1;
                    col += 1;
                }
                let fval: f64 = num_str.parse().map_err(|_| LexError {
                    message: format!("invalid float literal '{}'", num_str),
                    span: Span {
                        line: start_line,
                        col: start_col,
                        start,
                        end: i,
                    },
                })?;
                tokens.push(Token {
                    kind: TokenKind::Float(fval.to_bits()),
                    span: Span {
                        line: start_line,
                        col: start_col,
                        start,
                        end: i,
                    },
                });
                continue;
            }
            let val: i128 = num_str.parse().map_err(|_| LexError {
                message: format!("invalid integer literal '{}'", num_str),
                span: Span {
                    line: start_line,
                    col: start_col,
                    start,
                    end: i,
                },
            })?;
            tokens.push(Token {
                kind: TokenKind::Int(val),
                span: Span {
                    line: start_line,
                    col: start_col,
                    start,
                    end: i,
                },
            });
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

        // Three-character operators (`+%=`, `..=`)
        if ch == '+' && i + 2 < len && bytes[i + 1] == b'%' && bytes[i + 2] == b'=' {
            i += 3;
            col += 3;
            tokens.push(Token {
                kind: TokenKind::PlusPctEq,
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
            ('*', Some('=')) => Some(TokenKind::StarEq),
            ('/', Some('=')) => Some(TokenKind::SlashEq),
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
            message: format!("unexpected character '{}'", ch),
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
pub(crate) fn interpolation_end(chars: &[char], mut i: usize) -> usize {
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
            (Mode::LineComment, '\n', _) => mode = Mode::Code,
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
