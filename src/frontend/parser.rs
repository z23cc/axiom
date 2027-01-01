use crate::ast::*;
use crate::frontend::fmt::made_up_number;
use crate::frontend::namespaces::VisibilityRule;
use crate::lexer::{Token, TokenKind, tokenize};
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

pub fn parse_module(src: &str) -> Result<Module, ParseError> {
    Parser::new(src)?.parse_arrays(None)
}

/// Compare two revisions with the same temporary numbers, avoiding names
/// written in either revision. Only the lower-numbered tree needs rebuilding.
pub(crate) fn align_temporaries(a: &str, b: &str, old: &mut Module, new: &mut Module) {
    if a == b || !(a.contains("__") || b.contains("__")) {
        return;
    }
    let (Ok(mut left), Ok(mut right)) = (Parser::new(a), Parser::new(b)) else {
        return;
    };
    let (parser, module, start) = match left.first_made_up.cmp(&right.first_made_up) {
        std::cmp::Ordering::Equal => return,
        std::cmp::Ordering::Less => (&mut left, old, right.first_made_up),
        std::cmp::Ordering::Greater => (&mut right, new, left.first_made_up),
    };
    parser.first_made_up = start;
    parser.next_made_up = start;
    if let Ok(parsed) = parser.parse_arrays(None) {
        *module = parsed;
    }
}

/// Preserve exactly the token boundaries accepted by the parser for source layout.
pub(crate) fn parse_with_tokens(src: &str) -> Result<(Module, Vec<Token>), ParseError> {
    let mut parser = Parser::new(src)?;
    let module = parser.parse_arrays(None)?;
    if parser.split_tokens.is_empty() {
        return Ok((module, parser.tokens));
    }
    let mut tokens = Vec::with_capacity(parser.tokens.len() + parser.split_tokens.len());
    let mut splits = parser.split_tokens.into_iter().peekable();
    for (i, token) in parser.tokens.into_iter().enumerate() {
        // `>>=` can be three tokens.
        while let Some((_, mut first)) = splits.next_if(|(at, _)| *at == i) {
            first.kind = TokenKind::Gt;
            first.span.end = first.span.start + 1;
            tokens.push(first);
        }
        tokens.push(token);
    }
    Ok((module, tokens))
}

/// Navigation marks identifiers to recover their locations in the AST.
/// Return marks consumed as contextual keywords separately from identifiers in the tree.
pub(crate) fn parse_marked_module(
    src: &str,
    original_name: impl Fn(&str) -> &str + 'static,
) -> Result<(Module, Vec<String>), ParseError> {
    let mut parser = Parser::new(src)?;
    parser.original_name = Rc::new(original_name);
    Ok((parser.parse_arrays(None)?, parser.marked_keywords))
}

pub(crate) fn parse_with_ranges(
    src: &str,
) -> Result<(Module, Vec<std::ops::Range<usize>>), ParseError> {
    parse_by(src, VisibilityRule::CURRENT)
}

/// `parse_with_ranges` for a text that follows `rule`.
pub(crate) fn parse_by(
    src: &str,
    rule: VisibilityRule,
) -> Result<(Module, Vec<std::ops::Range<usize>>), ParseError> {
    let mut ranges = Vec::new();
    let mut parser = Parser::new(src)?;
    parser.rule = rule;
    let module = parser.parse_arrays(Some(&mut ranges))?;
    Ok((module, ranges))
}

pub fn parse_expr_str(src: &str) -> Result<Expr, ParseError> {
    let mut p = Parser::new(src)?;
    let expr = p.parse_expr()?;
    p.expect_end()?;
    Ok(expr)
}

pub fn parse_block_str(src: &str) -> Result<Block, ParseError> {
    parse_block_with_tokens(src).map(|(block, _)| block)
}

pub(crate) fn parse_block_with_tokens(src: &str) -> Result<(Block, Vec<Token>), ParseError> {
    let mut p = Parser::new(src)?;
    let blk = p.parse_block()?;
    p.expect_end()?;
    Ok((blk, p.tokens))
}

/// The parser and every later pass recurse over the syntax tree. With a tree of `MAX_HEIGHT` they
/// need up to 50 MB in a debug build and 8 MB in a release build. A thread that compiles a program
/// of somebody else has to have this stack.
pub const STACK_SIZE: usize = 64 << 20;
const MAX_HEIGHT: usize = 500;

/// A thread for a pass over the syntax tree or over the code made from it.
pub(crate) fn pass_thread() -> std::thread::Builder {
    std::thread::Builder::new().stack_size(STACK_SIZE)
}

mod fixes;
pub use fixes::QuickFix;
pub(crate) use fixes::syntax_fix;
mod spellings;
pub use spellings::Spelling;
pub(crate) use spellings::{Edits, Reading};

struct Parser {
    rule: VisibilityRule,
    arrays: BTreeMap<usize, Span>,
    grouping: Option<fixes::Grouping>,
    spellings: Vec<spellings::Note>,
    /// The whole text and its number, for a `Reading`. It also has the notes of `calls` and `forms`.
    source: Option<Rc<str>>,
    file: usize,
    /// Whether this is the code in an f-string.
    in_format: bool,
    /// Patterns in the arms that are open.
    whole_variants: Vec<spellings::WholeVariant>,
    /// Original source positions indexed by decoded character, including the closing quote.
    format_positions: BTreeMap<usize, Vec<Span>>,
    tokens: Vec<Token>,
    marked_keywords: Vec<String>,
    original_name: Rc<dyn Fn(&str) -> &str>,
    pos: usize,
    no_struct_lit: bool,
    /// Where the last statement that is an expression starts.
    statement: usize,
    /// The number of open `nested` calls.
    depth: usize,
    /// The height of the tallest tree that the innermost open `nested` call has built.
    height: usize,
    /// Original tokens for rollback after speculative type arguments.
    split_tokens: Vec<(usize, Token)>,
    /// The first number for a name that the parser makes up. The text has no such name with this
    /// number or a higher one.
    first_made_up: u64,
    /// The next number, counted in each function. A position in the text would change with comments
    /// and white space, and so would everything that has a hash of the function.
    next_made_up: u64,
}

/// The names of one list, such as the parameters of a function. No two may be equal: every engine
/// would use only one of them.
struct DistinctNames {
    what: &'static str,
    seen: BTreeMap<String, Span>,
}

impl DistinctNames {
    fn new(what: &'static str) -> Self {
        Self {
            what,
            seen: BTreeMap::new(),
        }
    }

    fn add(&mut self, name: &str, span: Span) -> Result<(), ParseError> {
        match self.seen.insert(name.to_string(), span) {
            None => Ok(()),
            Some(first) => Err(ParseError {
                message: format!(
                    "a second {} '{name}': the first one is at {}:{}",
                    self.what, first.line, first.col
                ),
                span,
            }),
        }
    }
}

impl Parser {
    fn new(src: &str) -> Result<Self, ParseError> {
        Self::new_at(src, |span| span)
    }

    fn new_at(src: &str, locate: impl Fn(Span) -> Span) -> Result<Self, ParseError> {
        let mut tokens = tokenize(src).map_err(|e| ParseError {
            message: e.message,
            span: locate(e.span),
        })?;
        let mut format_positions = BTreeMap::new();
        let mut prefix = None;
        let mut spellings = Vec::new();
        for token in &mut tokens {
            let local = token.span;
            token.span = locate(local);
            spellings.extend(Self::number_spelling(token, &src[local.start..local.end]));
            if let TokenKind::Str(text) = &token.kind
                && prefix == Some(local.start)
                && text.contains(['{', '}'])
            {
                let mut positions = Vec::new();
                let mut line = local.line;
                let mut col = local.col + 1;
                let mut chars = src[local.start + 1..local.end].char_indices();
                while let Some((offset, ch)) = chars.next() {
                    let start = local.start + 1 + offset;
                    let mut end = start + ch.len_utf8();
                    if ch == '\\' {
                        // The lexer already validated the two-character escape.
                        chars.next();
                        end += 1;
                    }
                    positions.push(locate(Span {
                        line,
                        col,
                        start,
                        end,
                    }));
                    if ch == '\n' {
                        line += 1;
                        col = 1;
                    } else {
                        col += 1 + usize::from(ch == '\\');
                    }
                }
                format_positions.insert(token.span.start, positions);
            }
            prefix =
                matches!(&token.kind, TokenKind::Ident(name) if name == "f").then_some(local.end);
        }
        let taken = tokens.iter().filter_map(|t| made_up_number(&t.kind)).max();
        let first_made_up = taken.map_or(0, |n| n + 1);
        Ok(Self {
            rule: VisibilityRule::CURRENT,
            arrays: BTreeMap::new(),
            format_positions,
            tokens,
            marked_keywords: Vec::new(),
            original_name: Rc::new(|name| name),
            pos: 0,
            no_struct_lit: false,
            statement: usize::MAX,
            depth: 0,
            height: 0,
            grouping: None,
            spellings,
            source: None,
            file: 0,
            in_format: false,
            whole_variants: Vec::new(),
            split_tokens: Vec::new(),
            first_made_up,
            next_made_up: first_made_up,
        })
    }

    /// The number for the names that the parser makes up for one statement or literal.
    fn made_up(&mut self) -> u64 {
        self.next_made_up += 1;
        self.next_made_up - 1
    }

    fn expect_end(&self) -> Result<(), ParseError> {
        if self.check(&TokenKind::Eof) {
            return Ok(());
        }
        Err(ParseError {
            message: format!("unexpected trailing token {:?}", self.peek().kind),
            span: self.peek().span,
        })
    }

    fn too_deep(&self) -> ParseError {
        ParseError {
            message: format!(
                "nested more than {MAX_HEIGHT} levels deep: use a `let` or a function for a part of it"
            ),
            span: self.peek().span,
        }
    }

    /// Runs `f`, which parses one level below what is open.
    fn nested<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        if self.depth == MAX_HEIGHT {
            return Err(self.too_deep());
        }
        self.depth += 1;
        let outer = std::mem::take(&mut self.height);
        let res = f(self);
        self.depth -= 1;
        let grown = res.and_then(|t| self.grow().map(|()| t));
        self.height = self.height.max(outer);
        grown
    }

    /// Notes that a new node is above the tree that was just built.
    fn grow(&mut self) -> Result<(), ParseError> {
        self.height += 1;
        if self.height > MAX_HEIGHT {
            return Err(self.too_deep());
        }
        Ok(())
    }

    fn with_struct_lit<T>(&mut self, allow: bool, f: impl FnOnce(&mut Self) -> T) -> T {
        let prev = self.no_struct_lit;
        self.no_struct_lit = !allow;
        let res = f(self);
        self.no_struct_lit = prev;
        res
    }

    pub(super) fn parse_expr_no_struct_lit(&mut self) -> Result<Expr, ParseError> {
        self.with_struct_lit(false, Self::parse_expr)
    }
    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_n(&self, n: usize) -> &Token {
        &self.tokens[(self.pos + n).min(self.tokens.len() - 1)]
    }

    fn bump(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        tok
    }

    fn check(&self, kind: &TokenKind) -> bool {
        &self.peek().kind == kind
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.check(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, label: &str) -> Result<Token, ParseError> {
        if self.check(kind) {
            Ok(self.bump())
        } else {
            Err(ParseError {
                message: format!("expected {}, found {:?}", label, self.peek().kind),
                span: self.peek().span,
            })
        }
    }

    fn comma_between(&mut self, entries: &str) -> Result<(), ParseError> {
        if !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            self.expect(&TokenKind::Comma, &format!("',' between {entries}"))?;
        }
        Ok(())
    }

    fn expect_gt(&mut self) -> Result<(), ParseError> {
        if self.eat(&TokenKind::Gt) {
            return Ok(());
        }
        let remainder = match self.peek().kind {
            TokenKind::Shr => Some(TokenKind::Gt),
            TokenKind::Ge => Some(TokenKind::Eq),
            TokenKind::OpEq(BinOp::Shr) => Some(TokenKind::Ge),
            _ => None,
        };
        if let Some(kind) = remainder {
            let token = &mut self.tokens[self.pos];
            self.split_tokens.push((self.pos, token.clone()));
            token.kind = kind;
            token.span.start += 1;
            token.span.col += 1;
            return Ok(());
        }
        Err(ParseError {
            message: format!("expected '>', found {:?}", self.peek().kind),
            span: self.peek().span,
        })
    }

    fn parse_type_params_opt(&mut self) -> Result<Vec<String>, ParseError> {
        let mut type_params = Vec::new();
        let mut names = DistinctNames::new("type parameter");
        if self.eat(&TokenKind::Lt) {
            while !self.check(&TokenKind::Gt)
                && !self.check(&TokenKind::Shr)
                && !self.check(&TokenKind::Eof)
            {
                let (tp, span) = self.expect_type_binding("type parameter")?;
                names.add(&tp, span)?;
                type_params.push(tp);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect_gt()?;
        }
        Ok(type_params)
    }

    /// Failed lookahead must also undo nested splits of `>>` and `>=`.
    fn speculate<T>(&mut self, parse: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let (pos, height, splits) = (self.pos, self.height, self.split_tokens.len());
        let spellings = self.spellings.len();
        let result = parse(self);
        if result.is_none() {
            self.pos = pos;
            self.spellings.truncate(spellings);
            self.height = height;
            for (at, original) in self.split_tokens.drain(splits..).rev() {
                self.tokens[at] = original;
            }
        }
        result
    }

    fn try_parse_expr_type_args(&mut self) -> Option<String> {
        if !self.check(&TokenKind::Lt) {
            return None;
        }
        self.speculate(Self::parse_expr_type_args)
    }

    fn parse_expr_type_args(&mut self) -> Option<String> {
        self.bump(); // consume `<`
        let mut args = Vec::new();
        loop {
            args.push(self.parse_type().ok()?.display());
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect_gt().ok()?;
        (self.check(&TokenKind::LBrace) || self.check(&TokenKind::Dot)).then(|| args.join(","))
    }

    /// A name, or the name of an item in another module, such as `lib::Log`.
    fn parse_path(&mut self, label: &str) -> Result<String, ParseError> {
        let (mut name, _) = self.expect_ident(label)?;
        while self.eat(&TokenKind::ColonColon) {
            let (sub, _) = self.expect_ident(label)?;
            name = format!("{name}::{sub}");
        }
        Ok(name)
    }

    fn eat_contextual(&mut self, word: &str) -> bool {
        if !matches!(&self.peek().kind, TokenKind::Ident(s) if (self.original_name)(s) == word) {
            return false;
        }
        if let TokenKind::Ident(s) = self.bump().kind
            && s != word
        {
            self.marked_keywords.push(s);
        }
        true
    }

    /// Unqualified declarations share a namespace with constructors. Member
    /// names (fields, methods and variant tags) are always selected by a path.
    fn expect_binding(&mut self, label: &str) -> Result<(String, Span), ParseError> {
        let (name, span) = self.expect_ident(label)?;
        let original = (self.original_name)(&name);
        if let Some(owner) = crate::opt::shorthand::enum_of(original) {
            return Err(ParseError {
                message: format!(
                    "`{original}` is reserved for the {owner} constructor. Choose a different {label}"
                ),
                span,
            });
        }
        Ok((name, span))
    }

    fn expect_type_binding(&mut self, label: &str) -> Result<(String, Span), ParseError> {
        let (name, span) = self.expect_binding(label)?;
        self.check_type_name(&name, span, label)?;
        Ok((name, span))
    }

    // State tags also occupy type arguments. Built-in constructors such as
    // Vec<u64> can reduce to the bare name internally.
    fn check_type_name(&self, name: &str, span: Span, label: &str) -> Result<(), ParseError> {
        let original = (self.original_name)(name);
        if matches!(
            original,
            "i64"
                | "u64"
                | "f64"
                | "bool"
                | "str"
                | "unit"
                | "Vec"
                | "Map"
                | "Channel"
                | "Key"
                | "Tainted"
                | "Secret"
        ) {
            return Err(ParseError {
                message: format!("{label} cannot shadow built-in type `{original}`"),
                span,
            });
        }
        Ok(())
    }

    fn expect_ident(&mut self, label: &str) -> Result<(String, Span), ParseError> {
        if !matches!(self.peek().kind, TokenKind::Ident(_)) {
            let tok = self.peek();
            return Err(ParseError {
                message: format!("expected {}, found {:?}", label, tok.kind),
                span: tok.span,
            });
        }
        let tok = self.bump();
        let TokenKind::Ident(name) = tok.kind else {
            unreachable!()
        };
        Ok((name, tok.span))
    }

    fn parse_tier_opt(&mut self) -> Result<Tier, ParseError> {
        if let TokenKind::AtIdent(name) = self.peek().kind.clone() {
            let span = self.bump().span;
            match name.as_str() {
                "server" => Ok(Tier::Server),
                "client" => Ok(Tier::Client),
                "edge" => Ok(Tier::Edge),
                "gpu" => Ok(Tier::Gpu),
                _ => Err(ParseError {
                    message: format!("unknown tier annotation '@{}'", name),
                    span,
                }),
            }
        } else {
            Ok(Tier::Shared)
        }
    }
}

pub(crate) mod arrays;
mod exprs;
pub(crate) use exprs::pattern_binds;
mod items;
mod stmts;
pub(crate) use stmts::stable_operand;
mod types;

#[cfg(test)]
mod tests;
