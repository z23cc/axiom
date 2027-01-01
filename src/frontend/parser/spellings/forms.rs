//! Statements, operators and patterns with a newer spelling.

use super::super::stmts::stable_operand;
use super::*;
use crate::ast::{BinOp, Block, Expr, Pattern, Stmt};
use crate::frontend::fmt::same_meaning;

fn field_of(variant: &str) -> Option<&'static str> {
    match variant {
        "Some" | "Ok" => Some("value"),
        "Err" => Some("error"),
        _ => None,
    }
}

fn shorthand_owner(name: &str) -> bool {
    let base = name.split('<').next();
    matches!(base, Some("Option" | "Result"))
}

impl Parser {
    fn range(&self, first: usize, last: usize) -> Range<usize> {
        self.tokens[first].span.start..self.tokens[last].span.end
    }

    /// The token that ends the one before `self.pos`, as the last of what was just parsed.
    fn last(&self) -> usize {
        self.pos - 1
    }

    /// Notes what is old in the body of a function.
    pub(in crate::frontend::parser) fn body_spellings(&mut self, body: &Block) {
        if self.source.is_none() {
            return;
        }
        let close = self.last();
        if let (None, Some(Stmt::Return { value, span })) = (&body.tail, body.stmts.last()) {
            let Some(first) = self.token_at(span.start) else {
                return;
            };
            let semi = self.range(close - 1, close - 1);
            let edits = match value {
                Some(_) => vec![
                    (span.start..self.tokens[first + 1].span.start, String::new()),
                    (semi, String::new()),
                ],
                None => vec![(self.with_space(span.start..semi.end), String::new())],
            };
            self.note(TAIL_RETURN, edits);
        }
        if let Some(tail) = &body.tail
            && matches!(**tail, Expr::UnitLit(_))
            && self.tokens[close - 1].kind == TokenKind::RParen
        {
            let unit = self.with_space(self.range(close - 2, close - 1));
            self.note(UNIT_VALUE, vec![(unit, String::new())]);
        }
    }

    /// `range` with the white space before it, and after it if nothing else is in the block.
    fn with_space(&self, range: Range<usize>) -> Range<usize> {
        let start = self.text(0..range.start).trim_end().len();
        let after = &self.source.as_deref().unwrap_or_default()[range.end..];
        let space = after.len() - after.trim_start().len();
        let is_alone = self.text(0..start).ends_with('{') && after[space..].starts_with('}');
        start..range.end + if is_alone { space } else { 0 }
    }

    /// Notes `b == true` and the like, which was just parsed. `lhs` starts with token `first`.
    pub(in crate::frontend::parser) fn bool_compare(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        first: usize,
        rhs: &Expr,
    ) {
        let Expr::BoolLit(value, _) = rhs else { return };
        let last = self.last();
        if self.source.is_none()
            || !matches!(op, BinOp::Eq | BinOp::Ne)
            || last < first + 2
            || self.tokens[last].kind == TokenKind::RParen
        {
            return;
        }
        // The literal is one token after the operator.
        let end = self.tokens[last - 2].span.end;
        let mut edits = Vec::new();
        let mut close = "";
        if (op == BinOp::Eq) != *value {
            let start = self.tokens[first].span.start;
            let loose = matches!(lhs, Expr::Binary { .. }) && !self.is_closed(first, last - 2);
            close = if loose { ")" } else { "" };
            edits.push((start..start, if loose { "!(" } else { "!" }.to_string()));
        }
        edits.push((end..self.tokens[last].span.end, close.into()));
        self.note(BOOL_COMPARE, edits);
    }

    /// Notes what is old in the assignment that starts with token `first` and has the `operator`
    /// `=` or the like. Its `;` is the last token.
    pub(in crate::frontend::parser) fn assignment(
        &mut self,
        target: &Expr,
        value: &Expr,
        first: usize,
        operator: &Token,
    ) {
        if self.source.is_none() {
            return;
        }
        let Some(operator) = self.token_at(operator.span.start) else {
            return;
        };
        let place = self.range(first, operator - 1);
        // It is a place to write to, and not a read.
        self.spellings.retain(|n| {
            n.rule.code != MAP_GET.code || n.site.as_ref().map(|s| &s.0) != Some(&place)
        });
        let key = match target {
            Expr::TableIndex { key, .. } => Some(&**key),
            _ => None,
        };
        let end = self.last();
        let kind = &self.tokens[operator].kind;
        if *kind == TokenKind::Eq {
            self.compound(target, value, first, operator, place);
            return;
        }
        let (Some(key), Expr::TableIndex { table, .. }) = (key, target) else {
            return;
        };
        let op = match kind {
            TokenKind::PlusEq => "+",
            TokenKind::MinusEq => "-",
            TokenKind::StarEq => "*",
            TokenKind::SlashEq => "/",
            TokenKind::PlusPctEq => "+%",
            _ => return,
        };
        let text = self.source.as_deref().unwrap_or_default();
        let index = self.tokens[first + 2].span.start..self.tokens[operator - 2].span.end;
        let index = text.get(index).unwrap_or_default();
        let loose = matches!(value, Expr::Binary { .. }) && !self.is_closed(operator + 1, end - 1);
        let (open, shut) = if loose { ("(", ")") } else { ("", "") };
        let last = self.tokens[end - 1].span.end;
        let edits = vec![
            (
                self.tokens[operator].span.start..self.tokens[operator + 1].span.start,
                format!("= {table}.get_or({index}, {ZERO}) {op} {open}"),
            ),
            (last..last, shut.into()),
        ];
        // The value was computed before the read, and the key once.
        let same = stable_operand(key) && stable_operand(value);
        self.note(MAP_COMPOUND, edits)
            .at(place, Want::Map)
            .only_if(same);
    }

    /// Notes `n = n + 1`.
    fn compound(
        &mut self,
        target: &Expr,
        value: &Expr,
        first: usize,
        operator: usize,
        place: Range<usize>,
    ) {
        let Expr::Binary { op, lhs, rhs, .. } = value else {
            return;
        };
        let text = match op {
            BinOp::Add => "+=",
            BinOp::Sub => "-=",
            BinOp::Mul => "*=",
            BinOp::Div => "/=",
            BinOp::WrapAdd => "+%=",
            _ => return,
        };
        let len = operator - first;
        let same = (0..len)
            .all(|nth| self.tokens[first + nth].kind == self.tokens[operator + 1 + nth].kind);
        if !same || !same_meaning(target, &**lhs) {
            return;
        }
        // The new form computes the operand first, and then reads the place.
        let operand = operator + 2 + len;
        let untouched = match target {
            Expr::Var(name, _) => {
                !self.tokens[operand..self.last()]
                    .iter()
                    .any(|t| match &t.kind {
                        TokenKind::Ident(n) => n == name,
                        TokenKind::Str(s) => s.contains(name.as_str()),
                        _ => false,
                    })
            }
            _ => false,
        };
        if !(stable_operand(target) && (untouched || stable_operand(rhs))) {
            return;
        }
        let edit = (
            self.tokens[operator].span.start..self.tokens[operand].span.start,
            format!("{text} "),
        );
        let note = self.note(COMPOUND_ASSIGN, vec![edit]);
        if let Expr::TableIndex { .. } = target {
            note.at(place, Want::NotMap);
        }
    }

    /// Notes `for i in (a..b)`, whose range starts with token `first`.
    pub(in crate::frontend::parser) fn range_parens(&mut self, range: &Expr, first: usize) {
        if self.source.is_some()
            && matches!(range, Expr::MethodCall { receiver, method, .. }
                if receiver == "Range" && method == "new")
            && self.tokens[first].kind == TokenKind::LParen
            && self.is_closed(first, self.last())
        {
            let (open, close) = (
                self.range(first, first),
                self.range(self.last(), self.last()),
            );
            self.note(
                RANGE_PARENS,
                vec![(open, String::new()), (close, String::new())],
            );
        }
    }

    /// Notes `match b { true => x, false => y }`, which starts with token `first`.
    pub(in crate::frontend::parser) fn bool_match(&mut self, e: &Expr, first: usize) {
        let Expr::Match {
            scrutinee, arms, ..
        } = e
        else {
            return;
        };
        let [yes, no] = arms.as_slice() else { return };
        if self.source.is_none() || yes.guard.is_some() || no.guard.is_some() {
            return;
        }
        let swapped = match (&yes.pattern, &no.pattern) {
            (Pattern::Bool(true), Pattern::Bool(false) | Pattern::Wildcard) => false,
            (Pattern::Bool(false), Pattern::Bool(true) | Pattern::Wildcard) => true,
            _ => return,
        };
        let arms = [yes, no].map(|arm| self.token_at(arm.span.start));
        let [Some(a), Some(b)] = arms else {
            return;
        };
        let close = self.last();
        let comma = usize::from(self.tokens[close - 1].kind == TokenKind::Comma);
        let loose = swapped
            && matches!(**scrutinee, Expr::Binary { .. })
            && !self.is_closed(first + 1, a - 2);
        let (start, end) = (|at| self.start(at), |at| self.end(at));
        let head = match (swapped, loose) {
            (false, _) => "if ",
            (true, false) => "if !",
            (true, true) => "if !(",
        };
        let edits = vec![
            (start(first)..start(first + 1), head.into()),
            (
                end(a - 2)..start(a + 2),
                if loose { ") { " } else { " { " }.into(),
            ),
            (end(b - 2)..start(b + 2), " } else { ".into()),
            (end(close - 1 - comma)..end(close), " }".into()),
        ];
        self.note(BOOL_MATCH, edits);
    }

    /// Notes `new Option<T>.Some { value: x }` and `Option<T>.None`, which starts with token
    /// `first`. `name` is the type and `head` the token of the variant.
    pub(in crate::frontend::parser) fn option_value(
        &mut self,
        name: &str,
        variant: &str,
        fields: &[(String, Expr)],
        first: usize,
        head: usize,
    ) {
        if self.source.is_none() || !shorthand_owner(name) {
            return;
        }
        let close = self.last();
        let start = self.tokens[first].span.start;
        let edits = match (field_of(variant), fields) {
            (None, []) if variant == "None" => {
                vec![(start..self.tokens[close].span.end, "None".into())]
            }
            (Some(field), [(written, _)]) if field == written => {
                let named = self.tokens[head + 3].kind == TokenKind::Colon;
                let value = head + if named { 4 } else { 2 };
                let comma = usize::from(self.tokens[close - 1].kind == TokenKind::Comma);
                vec![
                    (start..self.tokens[value].span.start, format!("{variant}(")),
                    (
                        self.tokens[close - 1 - comma].span.end..self.tokens[close].span.end,
                        ")".into(),
                    ),
                ]
            }
            _ => return,
        };
        // Only the type of the place gives the arguments that the value leaves open.
        let is_plain = matches!(name, "Option<u64>" | "Option<str>" | "Option<bool>");
        let is_open = name.contains('<') && !(variant == "Some" && is_plain);
        let ty = first + usize::from(self.tokens[first].kind == TokenKind::Ident("new".into()));
        let ty = self.text(self.start(ty)..self.start(head - 1)).to_string();
        self.note(OPTION_VALUE, edits).place = is_open.then_some(ty);
    }

    /// Gives the binding `let name = value;` the type that the new spelling of `value` leaves open.
    /// `name` ends at `after`, and the value has the tokens from `first` on.
    pub(in crate::frontend::parser) fn let_spelling(&mut self, after: usize, first: usize) {
        if self.source.is_none() {
            return;
        }
        let value = self.range(first, self.last());
        for note in &mut self.spellings {
            let (Some((start, _)), Some((end, _))) = (note.edits.first(), note.edits.last()) else {
                continue;
            };
            if start.start != value.start || end.end != value.end {
                continue;
            }
            if let Some(ty) = note.place.take() {
                note.edits.insert(0, (after..after, format!(": {ty}")));
            }
        }
    }

    /// Notes `Option<T>.Some(x)`, `Option<T>.None` and the like as a pattern. It starts with token
    /// `first`, and `variant` is the token of the variant.
    pub(in crate::frontend::parser) fn option_pattern(
        &mut self,
        pattern: &Pattern,
        first: usize,
        variant_at: usize,
    ) {
        let Pattern::Variant {
            typestate,
            variant,
            bind,
            payload,
        } = pattern
        else {
            return;
        };
        if self.source.is_none() || !shorthand_owner(typestate) {
            return;
        }
        let start = self.tokens[first].span.start;
        let head = start..self.tokens[variant_at].span.start;
        let end = self.tokens[variant_at].span.end;
        let shown = self.last() > variant_at;
        match (bind, payload) {
            _ if variant == "None" && !shown => {
                self.note(OPTION_PATTERN, vec![(head, String::new())]);
            }
            (None, _) | (_, true) if field_of(variant).is_some() => {
                let mut edits = vec![(head, String::new())];
                if !shown {
                    edits.push((end..end, "(_)".into()));
                }
                self.note(OPTION_PATTERN, edits);
            }
            // `as x`, where the arm can use the whole variant.
            (Some(name), false) if field_of(variant).is_some() => {
                let last = self.last();
                self.whole_variants.push(WholeVariant {
                    name: name.clone(),
                    field: field_of(variant).unwrap_or_default(),
                    edits: vec![
                        (head, String::new()),
                        (end..self.tokens[last].span.start, "(".into()),
                        (
                            self.tokens[last].span.end..self.tokens[last].span.end,
                            ")".into(),
                        ),
                    ],
                    first: self.pos,
                });
            }
            _ => {}
        }
    }

    /// Notes the patterns `Option<T>.Some as x` of an arm that was just parsed and had `before` of
    /// them open, if the arm only uses the value of `x`.
    pub(in crate::frontend::parser) fn arm_spellings(&mut self, before: usize) {
        for whole in self.whole_variants.split_off(before) {
            let mut edits = whole.edits;
            let mut only_value = true;
            for at in whole.first..self.pos {
                match &self.tokens[at].kind {
                    TokenKind::Ident(name) if *name == whole.name => {
                        let is_member = self.tokens[at - 1].kind == TokenKind::Dot;
                        let is_label = self.tokens[at + 1].kind == TokenKind::Colon;
                        let has_value = self.tokens[at + 1].kind == TokenKind::Dot
                            && self.tokens[at + 2].kind == TokenKind::Ident(whole.field.into());
                        if has_value && !is_member {
                            let field = self.range(at + 1, at + 2);
                            edits.push((field, String::new()));
                        } else if !is_member && !is_label {
                            only_value = false;
                        }
                    }
                    // The names in a text with `{x}` are not tokens here.
                    TokenKind::Str(text) if text.contains(whole.name.as_str()) => {
                        only_value = false
                    }
                    _ => {}
                }
            }
            self.note(OPTION_PATTERN, edits).only_if(only_value);
        }
    }
}

/// The pattern `Option<T>.Some as x`, whose arm has to be looked at.
pub(in crate::frontend::parser) struct WholeVariant {
    name: String,
    field: &'static str,
    edits: Edits,
    /// The first token after the pattern.
    first: usize,
}
