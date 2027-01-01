//! Calls with a newer spelling: the functions of `Str`, `get` and `set` of lists and maps, and the
//! constructors of both.

use super::super::stmts::stable_operand;
use super::*;
use crate::ast::{BinOp, CallArg, Expr, ParamMode};

/// What an argument is when text goes around it.
enum Shape {
    /// It can stand before a `.`.
    Simple,
    /// It needs parentheses there.
    Loose,
}

fn shape(e: &Expr) -> Shape {
    match e {
        Expr::Var(..)
        | Expr::StrLit(..)
        | Expr::IntLit(..)
        | Expr::BoolLit(..)
        | Expr::FormatStr { .. }
        | Expr::Call { .. }
        | Expr::MethodCall { .. }
        | Expr::MethodCallExpr { .. }
        | Expr::FieldAccess { .. }
        | Expr::TableIndex { .. }
        | Expr::Old(..)
        | Expr::Sanitize { .. }
        | Expr::Declassify { .. }
        | Expr::Try { .. } => Shape::Simple,
        _ => Shape::Loose,
    }
}

/// The tokens of a call that was just parsed.
struct Call {
    first: usize,
    /// The `(`.
    open: usize,
    close: usize,
    /// The first and the last token of each argument.
    args: Vec<(usize, usize)>,
}

impl Parser {
    fn call(&self, first: usize, args: &[CallArg]) -> Option<Call> {
        let close = self.pos - 1;
        if args.iter().any(|a| a.mode == ParamMode::Mut) {
            return None;
        }
        let starts = args.iter().map(|a| self.token_at(a.span.start));
        let starts = starts.collect::<Option<Vec<usize>>>()?;
        let comma = self.tokens[close - 1].kind == TokenKind::Comma;
        let ends = starts.iter().skip(1).map(|next| next - 2);
        let ends = ends.chain([close - 1 - usize::from(comma)]);
        Some(Call {
            first,
            open: starts.first().map_or(close - 1, |at| at - 1),
            close,
            args: starts.iter().copied().zip(ends).collect(),
        })
    }

    /// The brackets that `e` needs to stand before a `.`.
    fn brackets(&self, e: &Expr, tokens: (usize, usize)) -> (&'static str, &'static str) {
        match shape(e) {
            Shape::Loose if !self.is_closed(tokens.0, tokens.1) => ("(", ")"),
            _ => ("", ""),
        }
    }

    /// Notes what is old in the call `e`, whose first token is `first`. `dot` is the one before the
    /// name of the method.
    pub(in crate::frontend::parser) fn call_spellings(&mut self, e: &Expr, first: usize) {
        if self.source.is_none() {
            return;
        }
        match e {
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let Some(call) = self.call(first, args) else {
                    return;
                };
                if call.open < 2 {
                    return;
                }
                match receiver.as_str() {
                    "Str" => self.text_function(&call, method, args),
                    _ if receiver.starts_with(char::is_uppercase) => {
                        self.constructor(&call, receiver, method);
                    }
                    _ => self.container_read(&call, method, args),
                }
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } if method != "$index" => {
                let Some(call) = self.call(first, args) else {
                    return;
                };
                if let Expr::MethodCall {
                    method: m, args: a, ..
                }
                | Expr::MethodCallExpr {
                    method: m, args: a, ..
                } = &**receiver
                    && m == "view"
                    && a.is_empty()
                    && matches!(method.as_str(), "get" | "len" | "has" | "contains")
                {
                    // `. view ( )` stands before the dot.
                    let dot = call.open - 2;
                    let before = self.end(dot - 5);
                    let view = self.end(dot - 1);
                    let site = self.start(first)..view;
                    self.note(VIEW, vec![(before..view, String::new())])
                        .at(site, Want::ListOrMap);
                }
                self.container_read(&call, method, args);
            }
            Expr::TableIndex { .. } | Expr::MethodCallExpr { .. } => {
                let close = self.pos - 1;
                let Some(open) = self.opening(close) else {
                    return;
                };
                let edits = vec![
                    (self.start(open)..self.end(open), ".get_or(".into()),
                    (self.start(close)..self.end(close), format!(", {ZERO})")),
                ];
                let site = self.start(first)..self.end(close);
                self.note(MAP_GET, edits).at(site, Want::Map);
            }
            _ => {}
        }
    }

    /// The `[` of the `]` at token `close`.
    pub(super) fn opening(&self, close: usize) -> Option<usize> {
        let mut depth = 0;
        (0..=close).rev().find(|&at| {
            match self.tokens[at].kind {
                TokenKind::RBracket => depth += 1,
                TokenKind::LBracket => depth -= 1,
                _ => {}
            }
            depth == 0
        })
    }

    fn container_read(&mut self, call: &Call, method: &str, args: &[CallArg]) {
        let (("get", [_]), [arg]) = ((method, args), call.args.as_slice()) else {
            return;
        };
        let site = self.start(call.first)..self.end(call.close);
        let after = self.end(arg.1)..self.end(call.close);
        let dot = call.open - 2;
        let edits = vec![
            (self.start(dot)..self.end(call.open), "[".into()),
            (after.clone(), "]".into()),
        ];
        self.note(INDEX_GET, edits).at(site.clone(), Want::List);
        let name = self.start(dot + 1)..self.end(dot + 1);
        let edits = vec![(name, "get_or".into()), (after, format!(", {ZERO})"))];
        self.note(MAP_GET, edits).at(site, Want::Map);
    }

    /// Notes the statement `v.set(i, x);` that starts with token `first`. Its `;` is the last token.
    pub(in crate::frontend::parser) fn set_statement(&mut self, e: &Expr, first: usize) {
        let (Expr::MethodCall { method, args, .. } | Expr::MethodCallExpr { method, args, .. }) = e
        else {
            return;
        };
        if self.source.is_none() || method != "set" || args.len() != 2 {
            return;
        }
        self.pos -= 1;
        let call = self.call(first, args);
        self.pos += 1;
        let Some(call) = call else { return };
        let site = self.start(first)..self.end(call.close);
        let [index, value] = call.args[..] else {
            return;
        };
        let edits = vec![
            (self.start(call.open - 2)..self.end(call.open), "[".into()),
            (self.end(index.1)..self.start(value.0), "] = ".into()),
            (self.end(value.1)..self.end(call.close), String::new()),
        ];
        // An assignment can evaluate the value before the index.
        let ordered = stable_operand(&args[0].expr) || stable_operand(&args[1].expr);
        self.note(INDEX_SET, edits)
            .at(site, Want::ListOrMap)
            .only_if(ordered);
    }

    fn constructor(&mut self, call: &Call, receiver: &str, method: &str) {
        let start = self.start(call.first);
        let written = self.text(start..self.start(call.open - 2)).trim_end();
        let base = receiver.split('<').next().unwrap_or_default();
        let kind = |name: &str| match name {
            "str" | "u8" | "f64" | "f32" => Some(name.to_string()),
            _ => None,
        };
        let range = start..self.end(call.close);
        let (name, elem) = match (base, method.split_once('_')) {
            ("Vec", _) if method == "new" => {
                let args = written.strip_prefix("Vec").map(str::trim_start);
                let args = args.and_then(|a| a.strip_prefix('<')?.strip_suffix('>'));
                ("new", args.unwrap_or(ELEMENT).to_string())
            }
            ("Vec", Some(("new", ty))) if kind(ty).is_some() => ("new", ty.into()),
            ("Vec", Some(("zeroed", "u8"))) => ("zeroed", "u8".into()),
            ("Vec", _) if let Some(ty) = method.strip_prefix("with_capacity_") => {
                let Some(ty) = kind(ty) else { return };
                ("with_capacity", ty)
            }
            ("Map", _) if written == "Map" => {
                let (name, key) = match method {
                    "new" => ("new", "u64"),
                    "with_capacity" => ("with_capacity", "u64"),
                    "new_str" => ("new", "str"),
                    "with_capacity_str" => ("with_capacity", "str"),
                    _ => return,
                };
                return self.map_constructor(call, name, key);
            }
            ("StrMap", _) if matches!(method, "new" | "with_capacity") => {
                return self.map_constructor(call, method, "str");
            }
            _ => return,
        };
        if name == "new" {
            let note = self.note(LIST_NEW, vec![(range.clone(), "[]".into())]);
            note.place = Some(format!("Vec<{elem}>"));
            if elem == ELEMENT {
                note.at(range, Want::NewList);
            }
        } else {
            let edit = (start..self.start(call.open), format!("Vec<{elem}>.{name}"));
            self.note(LIST_TYPE, vec![edit]);
        }
    }

    fn map_constructor(&mut self, call: &Call, name: &str, key: &str) {
        let range = self.start(call.first)..self.start(call.open);
        let site = range.start..self.end(call.close);
        let note = self.note(MAP_NEW, vec![(range, format!("{ELEMENT}.{name}"))]);
        note.place = Some(format!("Map<{key}, u64>"));
        note.at(site, Want::NewMap);
    }

    /// Notes `Str.name(args)`.
    fn text_function(&mut self, call: &Call, name: &str, args: &[CallArg]) {
        let method = |method, extra, after| Some((method, extra, after));
        let known = match (name, args.len()) {
            ("len", 1) => method("len", "", ""),
            ("slice" | "replace", 3) => method(name, "", ""),
            ("contains" | "starts_with" | "ends_with" | "split" | "count_byte" | "join", 2) => {
                method(name, "", "")
            }
            ("trim", 1) => method("trim_ascii", "", ""),
            ("to_lower", 1) => method("to_ascii_lowercase", "", ""),
            ("to_upper", 1) => method("to_ascii_uppercase", "", ""),
            ("byte_at", 2) => method("byte_at_or", ", 0", ""),
            ("to_u64", 1) => method("parse_u64", "", ".unwrap_or(0)"),
            ("parse_u64_at", 2) => method("parse_u64_at", "", ".unwrap_or(0)"),
            ("find_byte_opt", 3) => method("find_byte", "", ""),
            _ => None,
        };
        if let Some((name, extra, after)) = known {
            let edits = self.as_method(call, args, name, extra, after);
            self.note(TEXT_METHOD, edits);
            return;
        }
        match (name, args) {
            ("find_byte", [_, _, _]) => {
                let range = self.start(call.first)..self.start(call.open);
                self.old_by_hand(TEXT_FIND_BYTE, range);
            }
            ("eq", [a, b]) => self.text_eq(call, a, b),
            ("concat", [a, b]) => self.text_concat(call, [&a.expr, &b.expr]),
            ("eq_slice", [_, start, len, _]) => {
                let end = self.range_end(call, [&start.expr, &len.expr], 1);
                self.text_ranges(call, args, "slice_eq", vec![end]);
            }
            ("slice_eq", [_, a, n, b, m]) => {
                let ends = vec![
                    self.range_end(call, [&a.expr, &n.expr], 1),
                    self.range_end(call, [&b.expr, &m.expr], 3),
                ];
                self.text_ranges(call, args, "slices_eq", ends);
            }
            _ => {}
        }
    }

    /// `f(a, b)` as `a.name(b)`.
    fn as_method(
        &self,
        call: &Call,
        args: &[CallArg],
        name: &str,
        extra: &str,
        after: &str,
    ) -> Edits {
        let text = call.args[0];
        let (open, shut) = self.brackets(&args[0].expr, text);
        let mut edits = vec![(self.start(call.first)..self.start(text.0), open.into())];
        let close = self.end(call.close);
        match call.args.get(1) {
            Some(next) => {
                let between = self.end(text.1)..self.start(next.0);
                edits.push((between, format!("{shut}.{name}(")));
                let last = self.end(call.args[args.len() - 1].1);
                edits.push((last..close, format!("{extra}){after}")));
            }
            None => edits.push((
                self.end(text.1)..close,
                format!("{shut}.{name}({extra}){after}"),
            )),
        }
        edits
    }

    /// The end of the range for a start and a length, which are the arguments `nth` and `nth + 1`.
    /// A range whose end is too large was never equal to a text, and neither is one that wraps
    /// around and ends before its start. None if the old call can stop the program.
    fn range_end(&self, call: &Call, [start, len]: [&Expr; 2], nth: usize) -> Option<String> {
        let (at, size) = (call.args[nth], call.args[nth + 1]);
        let source = |(first, last)| self.text(self.start(first)..self.end(last)).to_string();
        let wrap = |e: &Expr, tokens: (usize, usize)| match e {
            Expr::Binary { .. } if !self.is_closed(tokens.0, tokens.1) => {
                format!("({})", source(tokens))
            }
            _ => source(tokens),
        };
        let (a, n) = (wrap(start, at), wrap(len, size));
        let of_text = match len {
            Expr::MethodCall { method, .. } | Expr::MethodCallExpr { method, .. } => {
                method == "len"
            }
            _ => false,
        };
        match (start, len) {
            (Expr::IntLit(0, _), _) => Some(source(size)),
            (Expr::IntLit(a, _), Expr::IntLit(n, _)) => Some((a + n).to_string()),
            (Expr::IntLit(..), _) if of_text => Some(format!("{a} + {n}")),
            _ if !stable_operand(start) => None,
            // `b - a` stops the program if `b` is less, and the range does not.
            (
                _,
                Expr::Binary {
                    op: BinOp::Sub,
                    rhs,
                    ..
                },
            ) if crate::frontend::fmt::same_meaning(&**rhs, start) => None,
            _ => Some(format!("{a} +% {n}")),
        }
    }

    fn text_ranges(
        &mut self,
        call: &Call,
        args: &[CallArg],
        name: &str,
        ends: Vec<Option<String>>,
    ) {
        let Some(ends) = ends.into_iter().collect::<Option<Vec<_>>>() else {
            let range = self.start(call.first)..self.start(call.open);
            return self.old_by_hand(TEXT_RANGE, range);
        };
        let mut edits = self.as_method(call, args, name, "", "");
        let close = edits.pop();
        for (nth, end) in ends.into_iter().enumerate() {
            let (first, last) = call.args[2 + 2 * nth];
            edits.push((self.start(first)..self.end(last), end));
        }
        edits.extend(close);
        self.note(TEXT_RANGE, edits);
    }

    fn text_eq(&mut self, call: &Call, a: &CallArg, b: &CallArg) {
        use TokenKind::*;
        let mut start = call.first;
        let before = |at: usize| at.checked_sub(1).map(|at| &self.tokens[at].kind);
        let negated = before(start) == Some(&Bang);
        if negated {
            start -= 1;
        }
        let free = matches!(
            before(start),
            None | Some(
                LParen
                    | LBrace
                    | RBrace
                    | LBracket
                    | Comma
                    | Semi
                    | AndAnd
                    | OrOr
                    | Eq
                    | FatArrow
                    | If
                    | While
                    | Pipe
                    | Colon
                    | Return
                    | Match
            )
        ) && matches!(
            self.peek().kind,
            RParen | RBrace | LBrace | RBracket | Comma | Semi | AndAnd | OrOr | FatArrow | Eof
        );
        let (open, shut) = if free { ("", "") } else { ("(", ")") };
        let [(left, left_shut), (right, right_shut)] =
            [(a, call.args[0]), (b, call.args[1])].map(|(arg, at)| self.brackets(&arg.expr, at));
        let op = if negated { "!=" } else { "==" };
        let edits = vec![
            (
                self.start(start)..self.start(call.args[0].0),
                format!("{open}{left}"),
            ),
            (
                self.end(call.args[0].1)..self.start(call.args[1].0),
                format!("{left_shut} {op} {right}"),
            ),
            (
                self.end(call.args[1].1)..self.end(call.close),
                format!("{right_shut}{shut}"),
            ),
        ];
        self.note(TEXT_EQ, edits);
    }

    fn text_concat(&mut self, call: &Call, args: [&Expr; 2]) {
        let literals = args.iter().all(|e| matches!(e, Expr::StrLit(..)));
        let start = self.start(call.first);
        if literals || self.in_format {
            return self.old_by_hand(TEXT_CONCAT, start..self.start(call.open));
        }
        let mut edits: Edits = vec![(start..start, "f\"".into())];
        let mut at = start;
        for (e, (first, last)) in args.into_iter().zip(&call.args) {
            let (from, to) = (self.start(*first), self.end(*last));
            // The quotes of a literal go, and its text becomes a part of the new one.
            let (skip, quote, open, shut) = match e {
                Expr::StrLit(..) if first == last => (1, 1, "", ""),
                Expr::FormatStr { .. } if first + 1 == *last => (2, 1, "", ""),
                _ => (0, 0, "{", "}"),
            };
            edits.push((at..from + skip, open.into()));
            let escape: fn(char) -> Option<&'static str> = match e {
                Expr::StrLit(..) if skip == 1 => |c| match c {
                    '{' => Some("{{"),
                    '}' => Some("}}"),
                    _ => None,
                },
                _ if skip == 2 => |_| None,
                _ => |c| match c {
                    '"' => Some("\\\""),
                    '\\' => Some("\\\\"),
                    _ => None,
                },
            };
            let inner = from + skip..to - quote;
            let marks = self.text(inner.clone()).char_indices();
            let marks: Edits = marks
                .filter_map(|(nth, c)| {
                    let at = inner.start + nth;
                    Some((at..at + 1, escape(c)?.to_string()))
                })
                .collect();
            edits.extend(marks);
            edits.push((inner.end..to, shut.into()));
            at = to;
        }
        edits.push((at..self.end(call.close), "\"".into()));
        self.note(TEXT_CONCAT, edits);
    }
}
