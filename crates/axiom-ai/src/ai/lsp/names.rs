//! What each occurrence of a name in a file means, and the rename that is built on it.
//!
//! The tree has no spans for labels, bindings and types. So each occurrence gets a mark of its own,
//! and the place where the mark comes back in the tree tells what the occurrence is. An occurrence
//! that does not come back, or comes back with two meanings, has none, and nothing is renamed then.

use super::LspState;
use super::intellisense::is_valid_rename_ident;
use super::position::LineIndex;
use crate::ast::*;
use crate::check::{CheckResult, check_module};
use crate::frontend::namespaces::Names;
use crate::frontend::workspace::{LoadedWorkspace, canonical, item_span, walk_ax_files};
use crate::json::esc;
use crate::lexer::{TokenKind, tokenize};
use crate::parser::parse_module;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Meaning {
    /// A variable or a type parameter, by the place of the occurrence that binds it.
    Local(usize),
    /// A symbol of a module, with the text before `::`.
    Symbol(Option<String>),
    Keyword,
    /// Anything else, for the message.
    Other(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Use {
    pub start: usize,
    pub end: usize,
    pub meaning: Option<Meaning>,
    /// `x` in `new P { x }`: the label and the variable.
    shorthand: bool,
}

/// The places of `name` in `src`, also in the holes of format strings.
pub(super) fn occurrences(src: &str, name: &str) -> Result<Vec<(usize, usize)>, String> {
    let text: Vec<(usize, char)> = src.char_indices().collect();
    let mut found = Vec::new();
    collect_occurrences(&text, name, &mut found)?;
    match found.iter().find(|(start, end)| src[*start..*end] != *name) {
        None => Ok(found),
        Some(_) => Err(format!("'{name}' is written with an escape in a string")),
    }
}

/// `text` is the characters of a program or of a hole, with their offsets in the source.
fn collect_occurrences(
    text: &[(usize, char)],
    name: &str,
    out: &mut Vec<(usize, usize)>,
) -> Result<(), String> {
    let src: String = text.iter().map(|(_, c)| c).collect();
    let at: Vec<usize> = src.char_indices().map(|(at, _)| at).collect();
    let char_at = |offset: usize| at.partition_point(|start| *start < offset);
    let tokens = tokenize(&src).map_err(|e| e.message)?;
    for (nth, token) in tokens.iter().enumerate() {
        let next = tokens.get(nth + 1);
        let string = next.filter(|t| {
            matches!(t.kind, TokenKind::Str(_))
                && t.span.start == token.span.end
                && t.span.start > 0
        });
        let first = char_at(token.span.start);
        match (&token.kind, string) {
            (TokenKind::Ident(prefix), Some(string)) if prefix == "f" => {
                let inner = char_at(string.span.start) + 1..char_at(string.span.end) - 1;
                for hole in holes(&unescaped(&text[inner])) {
                    collect_occurrences(&hole, name, out)?;
                }
            }
            (TokenKind::Ident(ident), _) if ident == name => {
                let last = text[char_at(token.span.end) - 1];
                out.push((text[first].0, last.0 + last.1.len_utf8()));
            }
            _ => {}
        }
    }
    Ok(())
}

fn unescaped(text: &[(usize, char)]) -> Vec<(usize, char)> {
    let mut out = Vec::new();
    let mut chars = text.iter().copied();
    while let Some((at, c)) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some((at, 'n')) => (at, '\n'),
                Some((at, 't')) => (at, '\t'),
                Some((at, 'r')) => (at, '\r'),
                Some(other) => other,
                None => (at, c),
            },
            _ => (at, c),
        });
    }
    out
}

fn holes(text: &[(usize, char)]) -> Vec<Vec<(usize, char)>> {
    let mut out = Vec::new();
    let chars: Vec<_> = text.iter().map(|&(_, c)| c).collect();
    let mut i = 0;
    while i < text.len() {
        if text[i].1 != '{' {
            i += 1;
            continue;
        }
        i += 1;
        if text.get(i).is_some_and(|(_, c)| *c == '{') {
            i += 1;
            continue;
        }
        let start = i;
        let end = crate::lexer::interpolation_end(&chars, start);
        out.push(text[start..end].to_vec());
        i = end + 1;
    }
    out
}

// Format holes may decode escapes before identifiers reach the parser.
fn fresh_mark(src: &str) -> String {
    let decoded = src.replace('\\', "");
    let mut nonce = 0;
    loop {
        let mark = format!("__axiom_use_{nonce}Z");
        if !decoded.contains(&mark) {
            return mark;
        }
        nonce += 1;
    }
}

/// The meaning of each occurrence of `name` in `src`, which is this module of a program, or a file
/// whose imports cannot be loaded.
pub(super) fn uses(
    src: &str,
    name: &str,
    program: Option<(&LoadedWorkspace, &str)>,
) -> Result<Vec<Use>, String> {
    let places = occurrences(src, name)?;
    if name == "self" {
        return uses_of_self(src, places);
    }
    let mark = fresh_mark(src);
    let mut marked = String::with_capacity(src.len());
    let mut done = 0;
    for (nth, (_, end)) in places.iter().enumerate() {
        marked.push_str(&src[done..*end]);
        marked.push_str(&format!("{mark}{nth}_"));
        done = *end;
    }
    marked.push_str(&src[done..]);
    let parser_mark = mark.clone();
    let (module, keywords) = crate::parser::parse_marked_module(&marked, move |word| {
        word.rsplit_once(&parser_mark)
            .map_or(word, |(name, _)| name)
    })
    .map_err(|e| e.message)?;
    let alone;
    let names;
    let modules = match program {
        Some((ws, _)) => ws.modules(),
        None => {
            alone = parse_module(src).map_err(|e| e.message)?;
            vec![&alone]
        }
    };
    let has_state: Box<dyn Fn(&str) -> bool> = match program {
        Some((ws, module)) => {
            names = ws.names();
            Box::new(|base| names.has_state(module, base, name))
        }
        None => Box::new(
            |base| matches!(defines(modules[0], base), Some(Item::Typestate(ts)) if ts.has_state(name)),
        ),
    };
    let mut walk = Walk {
        mark: &mark,
        uses: places
            .into_iter()
            .map(|(start, end)| Use {
                start,
                end,
                meaning: None,
                shorthand: false,
            })
            .collect(),
        mixed: Vec::new(),
        has_state,
        called: Vec::new(),
        vars: Vec::new(),
        types: Vec::new(),
    };
    for keyword in keywords {
        for (nth, ..) in marks(&keyword, &mark) {
            walk.set(nth, Meaning::Keyword);
        }
    }
    walk.module(&module);
    // A call prefers one of the two, and no rename may depend on which.
    if modules.iter().any(|m| defines(m, name).is_some()) {
        walk.mixed.append(&mut walk.called);
    }
    for nth in walk.mixed {
        walk.uses[nth].meaning = None;
    }
    Ok(walk.uses)
}

/// The grammar knows the parameter `self`, so it can have no mark.
fn uses_of_self(src: &str, places: Vec<(usize, usize)>) -> Result<Vec<Use>, String> {
    let module = parse_module(src).map_err(|e| e.message)?;
    let methods = module.items.iter().flat_map(|item| match item {
        Item::Impl(i) => i.methods.iter().map(|m| m.span.start).collect(),
        Item::Trait(t) => t.methods.iter().map(|m| m.span.start).collect(),
        _ => Vec::new(),
    });
    let methods: Vec<usize> = methods.collect();
    let bound = |at: usize| {
        let method = methods.iter().filter(|start| **start <= at).max()?;
        places.iter().map(|p| p.0).find(|start| start >= method)
    };
    let one = |&(start, end): &(usize, usize)| Use {
        start,
        end,
        meaning: bound(start).map(Meaning::Local),
        shorthand: false,
    };
    Ok(places.iter().map(one).collect())
}

/// The marks in `text`, each with the text before and after it.
fn marks<'a>(text: &'a str, mark: &'a str) -> impl Iterator<Item = (usize, &'a str, &'a str)> {
    text.match_indices(mark).filter_map(move |(at, _)| {
        let (nth, after) = text[at + mark.len()..].split_once('_')?;
        let is_name = |c: char| c.is_alphanumeric() || c == '_';
        let before = text[..at].trim_end_matches(is_name);
        Some((nth.parse().ok()?, before, after))
    })
}

fn unmarked(text: &str, mark: &str) -> String {
    let mut parts = text.split(mark);
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        out.push_str(part.split_once('_').map_or(part, |(_, after)| after));
    }
    out
}

struct Walk<'a> {
    mark: &'a str,
    uses: Vec<Use>,
    mixed: Vec<usize>,
    /// Whether a type is a typestate that has a variant with the name.
    has_state: Box<dyn Fn(&str) -> bool + 'a>,
    /// Calls of a local variable.
    called: Vec<usize>,
    /// The bindings of the name in the scopes around, the innermost one last.
    vars: Vec<usize>,
    types: Vec<usize>,
}

impl Walk<'_> {
    fn set(&mut self, nth: usize, meaning: Meaning) {
        let old = self.uses[nth].meaning.replace(meaning);
        if old.is_some() && old != self.uses[nth].meaning {
            self.mixed.push(nth);
        }
    }

    fn other(&mut self, text: &str, what: &'static str) {
        for (nth, ..) in marks(text, self.mark) {
            self.set(nth, Meaning::Other(what));
        }
    }

    fn symbol(&mut self, text: &str) {
        self.named(text, None);
    }

    /// A name in a type, which can be a type parameter.
    fn type_name(&mut self, text: &str) {
        self.named(text, self.types.last().copied());
    }

    fn named(&mut self, text: &str, param: Option<usize>) {
        for (nth, before, after) in marks(text, self.mark) {
            let meaning = if after.starts_with("::") {
                Meaning::Other("a module")
            } else if let Some(path) = before.strip_suffix("::") {
                let is_path = |c: char| c.is_alphanumeric() || c == '_' || c == ':';
                let start = path.trim_end_matches(is_path).len();
                Meaning::Symbol(Some(unmarked(&path[start..], self.mark)))
            } else if let Some(binding) = param {
                Meaning::Local(binding)
            } else {
                Meaning::Symbol(None)
            };
            self.set(nth, meaning);
        }
    }

    fn binding(&self, text: &str) -> Option<(usize, usize)> {
        let (nth, before, after) = marks(text, self.mark).next()?;
        let alone = before.is_empty() && after.is_empty();
        Some((nth, *self.vars.last().filter(|_| alone)?))
    }

    /// A name that is a variable if there is one, and a symbol otherwise.
    fn value(&mut self, text: &str) {
        match self.binding(text) {
            Some((nth, binding)) => self.set(nth, Meaning::Local(binding)),
            None => self.symbol(text),
        }
    }

    fn bind(&mut self, text: &str) {
        self.bind_all(&[text]);
    }

    /// Bind one variable that `names` can spell more than once, as in `A(x) | B(x)`.
    fn bind_all(&mut self, names: &[&str]) {
        let found: Vec<usize> = names
            .iter()
            .flat_map(|n| marks(n, self.mark))
            .map(|m| m.0)
            .collect();
        if let Some(first) = found.first() {
            for nth in &found {
                self.set(*nth, Meaning::Local(self.uses[*first].start));
            }
            self.vars.push(self.uses[*first].start);
        }
    }

    fn scope(&mut self, inside: impl FnOnce(&mut Self)) {
        let (vars, types) = (self.vars.len(), self.types.len());
        inside(self);
        self.vars.truncate(vars);
        self.types.truncate(types);
    }

    fn type_params(&mut self, names: &[String]) {
        for (nth, ..) in names
            .iter()
            .flat_map(|n| marks(n, self.mark))
            .collect::<Vec<_>>()
        {
            let binding = self.uses[nth].start;
            self.set(nth, Meaning::Local(binding));
            self.types.push(binding);
        }
    }

    fn module(&mut self, m: &Module) {
        self.other(&m.name, "a module");
        for import in &m.imports {
            self.other(import, "a module");
        }
        for item in &m.items {
            self.scope(|w| w.item(item));
        }
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Struct(s) => {
                self.symbol(&s.name);
                self.type_params(&s.type_params);
                self.fields(&s.fields);
            }
            Item::Table(t) => {
                self.symbol(&t.name);
                self.fields(&t.fields);
            }
            Item::Typestate(ts) => {
                self.symbol(&ts.name);
                self.type_params(&ts.type_params);
                for v in &ts.variants {
                    self.other(&v.name, "a variant");
                    self.fields(&v.fields);
                }
            }
            Item::Effect(e) => {
                self.symbol(&e.name);
                for op in &e.ops {
                    self.signature(
                        &op.name,
                        "an operation of an effect",
                        &op.params,
                        &op.ret_ty,
                    );
                }
            }
            Item::Trait(t) => {
                self.symbol(&t.name);
                for m in &t.methods {
                    self.signature(&m.name, "a method", &m.params, &m.ret_ty);
                    m.uses.iter().for_each(|effect| self.symbol(effect));
                }
            }
            Item::ExternFn(f) => {
                self.symbol(&f.name);
                self.scope(|w| w.params(&f.params));
                self.ty(&f.ret_ty);
                for effect in f.uses.iter().flatten() {
                    self.symbol(effect);
                }
            }
            Item::TypeAlias(t) => {
                self.symbol(&t.name);
                self.ty(&t.base_ty);
                self.expr(&t.predicate);
            }
            Item::Test(t) => {
                self.other(&t.name, "a test");
                self.block(&t.body);
            }
            Item::Fn(f) => {
                self.symbol(&f.name);
                self.function(f);
            }
            Item::Impl(i) => {
                self.type_params(&i.type_params);
                self.type_name(&i.trait_name);
                self.type_name(&i.target_ty);
                for method in &i.methods {
                    self.other(&method.name, "a method");
                    self.scope(|w| w.function(method));
                }
            }
        }
    }

    fn fields(&mut self, fields: &[FieldDef]) {
        for field in fields {
            self.other(&field.name, "a field");
            self.ty(&field.ty);
        }
    }

    fn signature(&mut self, name: &str, what: &'static str, params: &[Param], ret: &TypeExpr) {
        self.other(name, what);
        self.scope(|w| w.params(params));
        self.ty(ret);
    }

    fn params(&mut self, params: &[Param]) {
        for p in params {
            self.ty(&p.ty);
            self.bind(&p.name);
        }
    }

    fn function(&mut self, f: &FnDef) {
        self.type_params(&f.type_params);
        for (_, bound) in &f.type_bounds {
            self.symbol(bound);
        }
        self.params(&f.params);
        self.ty(&f.ret_ty);
        for effect in &f.uses {
            self.symbol(effect);
        }
        for error in &f.fails {
            self.other(error, "an error");
        }
        self.exprs(&f.requires);
        self.exprs(f.decreases.as_slice());
        self.scope(|w| {
            w.bind(f.ensures_bind.as_deref().unwrap_or_default());
            w.exprs(&f.ensures);
        });
        self.block(&f.body);
    }

    fn applied(&mut self, base: &str, args: &str) {
        self.type_name(base);
        if (self.has_state)(&unmarked(base, self.mark)) {
            return self.other(args, "a variant");
        }
        for arg in split_top_level(args, ',') {
            self.ty(&TypeExpr::parse(arg));
        }
    }

    fn ty(&mut self, ty: &TypeExpr) {
        match ty {
            TypeExpr::Fn { params, ret, uses } => {
                let types = params.iter().chain([&**ret]);
                types.for_each(|ty| self.ty(ty));
                uses.iter().for_each(|effect| self.symbol(effect));
            }
            TypeExpr::Named(text) => match text.split_once('<') {
                Some((base, args)) => self.applied(base, args.strip_suffix('>').unwrap_or(args)),
                None => self.type_name(text),
            },
            TypeExpr::Key(table) => self.type_name(table),
            // The parser has no names yet, so `Option<Event>` is one of these too.
            TypeExpr::Typestate(name, variant) => self.applied(name, variant),
            TypeExpr::Union(types) => types.iter().for_each(|ty| self.ty(ty)),
            TypeExpr::Secret(owner, inner) => {
                self.other(owner, "the owner of a secret");
                self.ty(inner);
            }
            TypeExpr::Tainted(inner) => self.ty(inner),
            TypeExpr::I64
            | TypeExpr::U64
            | TypeExpr::F64
            | TypeExpr::Bool
            | TypeExpr::Str
            | TypeExpr::Unit => {}
        }
    }

    fn block(&mut self, b: &Block) {
        self.scope(|w| {
            b.stmts.iter().for_each(|s| w.stmt(s));
            w.exprs(b.tail.as_deref());
        });
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let {
                name, ty, value, ..
            } => {
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                self.expr(value);
                self.bind(name);
            }
            Stmt::Assign { target, value, .. } => {
                match target {
                    LValue::Var(name, _) => self.value(name),
                    LValue::Field { base, field, .. } => {
                        self.value(base);
                        self.other(field, "a field");
                    }
                    LValue::TableField {
                        table, key, field, ..
                    } => {
                        self.value(table);
                        self.expr(key);
                        self.other(field, "a field");
                    }
                    LValue::Index { base, index, .. } => {
                        self.value(base);
                        self.expr(index);
                    }
                }
                self.expr(value);
            }
            Stmt::Return { value, .. } => self.exprs(value),
            Stmt::Fail {
                err_name, message, ..
            } => {
                self.other(err_name, "an error");
                self.exprs(message);
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                self.block(then_blk);
                else_blk.iter().for_each(|b| self.block(b));
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                self.expr(cond);
                self.exprs(invariants);
                self.exprs(decreases);
                self.block(body);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => self.for_loop(var, &[start, end], body),
            Stmt::ForIn {
                var, iter, body, ..
            } => self.for_loop(var, &[iter], body),
            Stmt::ParFor {
                var,
                start,
                end,
                reduce,
                body,
                ..
            } => {
                if let Some((total, _)) = reduce {
                    self.value(total);
                }
                self.for_loop(var, &[start, end], body);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.block(body)
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::ExprStmt { expr, .. } => self.expr(expr),
        }
    }

    fn for_loop(&mut self, var: &str, over: &[&Expr], body: &Block) {
        self.exprs(over.iter().copied());
        self.scope(|w| {
            w.bind(var);
            w.block(body);
        });
    }

    fn exprs<'a>(&mut self, exprs: impl IntoIterator<Item = &'a Expr>) {
        for e in exprs {
            self.expr(e);
        }
    }

    fn labelled(&mut self, fields: &[(String, Expr)]) {
        for (label, value) in fields {
            match (marks(label, self.mark).next(), value) {
                (Some((nth, ..)), Expr::Var(name, _)) if name == label => {
                    self.uses[nth].shorthand = true;
                }
                _ => self.other(label, "a field"),
            }
            self.expr(value);
        }
    }

    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_) => {}
            Expr::Var(name, _) => self.value(name),
            Expr::Hole { name, .. } => self.other(name.as_deref().unwrap_or_default(), "a hole"),
            Expr::Old(expr, _)
            | Expr::Unary { expr, .. }
            | Expr::Declassify { expr, .. }
            | Expr::Sanitize { expr, .. }
            | Expr::Comptime { expr, .. }
            | Expr::Try { expr, .. } => self.expr(expr),
            Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Expr::FieldAccess { expr, field, .. } => {
                self.expr(expr);
                self.other(field, "a field");
            }
            Expr::TableIndex { table, key, .. } => {
                self.value(table);
                self.expr(key);
            }
            Expr::StructLit { name, fields, .. } => {
                self.ty(&TypeExpr::parse(name));
                self.labelled(fields);
            }
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                ..
            } => {
                self.ty(&TypeExpr::parse(typestate));
                self.other(variant, "a variant");
                self.labelled(fields);
            }
            Expr::Call { callee, args, .. } => {
                if let Some((nth, _)) = self.binding(callee) {
                    self.called.push(nth);
                }
                self.value(callee);
                self.exprs(args.iter().map(|a| &a.expr));
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                match self.binding(receiver) {
                    Some(_) => self.value(receiver),
                    None => self.ty(&TypeExpr::parse(receiver)),
                }
                self.other(source_method(method), "a method");
                self.exprs(args.iter().map(|a| &a.expr));
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                self.expr(receiver);
                self.other(source_method(method), "a method");
                self.exprs(args.iter().map(|a| &a.expr));
            }
            Expr::TierRpc { body, .. } => self.block(body),
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee);
                for arm in arms {
                    self.scope(|w| {
                        let mut names = Vec::new();
                        w.pattern(&arm.pattern, &mut names);
                        w.bind_all(&names);
                        w.exprs(&arm.guard);
                        w.expr(&arm.body);
                    });
                }
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond);
                self.block(then_blk);
                self.block(else_blk);
            }
            Expr::Handle {
                body, effect, arms, ..
            } => {
                self.symbol(effect);
                self.expr(body);
                for arm in arms {
                    self.other(&arm.op_name, "an operation of an effect");
                    self.scope(|w| {
                        arm.params.iter().for_each(|p| w.bind(p));
                        w.expr(&arm.body);
                    });
                }
            }
            Expr::Closure { params, body, .. } => self.scope(|w| {
                params.iter().for_each(|p| w.bind(p));
                w.expr(body);
            }),
            Expr::FormatStr { parts, .. } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        self.expr(e);
                    }
                }
            }
            Expr::VecLit { elems, .. } => self.exprs(elems),
        }
    }

    fn pattern<'a>(&mut self, p: &'a Pattern, names: &mut Vec<&'a str>) {
        match p {
            Pattern::Variant {
                typestate,
                variant,
                bind,
                ..
            } => {
                self.ty(&TypeExpr::parse(typestate));
                self.other(variant, "a variant");
                names.extend(bind.as_deref());
            }
            Pattern::Bind(name) => names.push(name),
            Pattern::Tuple(all) | Pattern::Or(all) => {
                all.iter().for_each(|p| self.pattern(p, names))
            }
            Pattern::Wildcard
            | Pattern::Int(_)
            | Pattern::Range { .. }
            | Pattern::Bool(_)
            | Pattern::Str(_) => {}
        }
    }
}

fn defines<'a>(m: &'a Module, name: &str) -> Option<&'a Item> {
    let is = |defined: &str| defined == name;
    m.items.iter().find(|item| match item {
        Item::Struct(x) => is(&x.name),
        Item::Table(x) => is(&x.name),
        Item::Typestate(x) => is(&x.name),
        Item::Effect(x) => is(&x.name),
        Item::Fn(x) => is(&x.name),
        Item::ExternFn(x) => is(&x.name),
        Item::TypeAlias(x) => is(&x.name),
        Item::Trait(x) => is(&x.name),
        Item::Test(_) | Item::Impl(_) => false,
    })
}

/// The identifier at `offset` or right before it.
pub(super) fn name_at(src: &str, offset: usize) -> Option<&str> {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let start = src[..offset].trim_end_matches(is_name).len();
    let end = src.len() - src[offset..].trim_start_matches(is_name).len();
    let name = &src[start..end];
    (!name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit())).then_some(name)
}

/// The files that a rename changes, with the new text and the edits of each.
type Edits = BTreeMap<PathBuf, (String, Vec<Use>)>;

/// The edit that gives the symbol at `offset` of the open document `uri` the name `new`.
pub(super) fn rename(
    state: &LspState,
    uri: &str,
    offset: usize,
    new: &str,
) -> Result<Option<String>, String> {
    let Some(src) = state.docs.get(uri) else {
        return Ok(None);
    };
    let Some(old) = name_at(src, offset) else {
        return Ok(None);
    };
    if !is_valid_rename_ident(new) {
        return Err(format!("'{new}' is not a name that a program can define"));
    }
    if !is_valid_rename_ident(old) {
        return Err(format!("'{old}' belongs to the language"));
    }
    if is_type_name(old) != is_type_name(new) {
        return Err(format!(
            "'{old}' and '{new}' must both be written like the name of a type (`Point`, `lib__Point`), or neither"
        ));
    }
    if old == new {
        return Ok(None);
    }
    let ws = state.load(uri).ok_or("the document is not open")??;
    let found = uses(src, old, Some((&ws, &ws.entry_module)))?;
    let Some(here) = found.iter().find(|u| u.start <= offset && offset <= u.end) else {
        return Ok(None);
    };
    let mut edits = Edits::new();
    let mut checked = Vec::new();
    match here.meaning.clone() {
        None => return Err(format!("it is not clear what '{old}' means here")),
        Some(Meaning::Keyword) => return Err(format!("'{old}' belongs to the language here")),
        Some(Meaning::Other(what)) => {
            return Err(format!(
                "'{old}' is {what}, and only variables, functions, types and other symbols of a module can be renamed"
            ));
        }
        Some(Meaning::Local(binding)) => {
            let (file, _, m) = &ws.files[&ws.entry_module];
            let file = file.clone();
            let (from, to) = item_around(m, offset);
            let inside = |start: usize| from <= start && start < to;
            if occurrences(src, new)?.iter().any(|(at, _)| inside(*at)) {
                return Err(format!("'{new}' is already used here"));
            }
            let (others, _) = other_programs(state, uri, &file)?;
            checked.extend(others.into_iter().filter(|(_, ws)| contains(ws, &file)));
            checked.push((state.path_of(uri), ws));
            for (_, ws) in &checked {
                if ws.modules().iter().any(|m| defines(m, new).is_some()) {
                    return Err(format!("a module here defines '{new}'"));
                }
                let mut files = ws.files.iter();
                let module = files.find(|(_, (path, ..))| *path == file);
                let mut found = uses(src, old, module.map(|(name, _)| (ws, name.as_str())))?;
                found.retain(|u| inside(u.start));
                let unclear = found.iter().any(|u| u.meaning.is_none());
                found.retain(|u| u.meaning == Some(Meaning::Local(binding)));
                let (_, renamed) = edits
                    .entry(file.clone())
                    .or_insert_with(|| (src.clone(), found.clone()));
                if unclear || *renamed != found {
                    return Err(format!("it is not clear what each '{old}' means here"));
                }
            }
        }
        Some(Meaning::Symbol(_)) => {
            let Some(module) = owner(&ws.names(), &ws.entry_module, old, &here.meaning) else {
                return Err(format!("no module here defines '{old}', or more than one"));
            };
            let owner = owner_file(&ws, module, old)?;
            let (mut others, broken) = other_programs(state, uri, &owner)?;
            for (text, error) in broken {
                if has_word(&text, old) || has_word(&text, new) {
                    return Err(format!(
                        "cannot tell what '{old}' means in other files: {error}"
                    ));
                }
            }
            others.push((state.path_of(uri), ws));
            // A file that uses the symbol imports its owner, so no other program has an edited file.
            others.retain(|(_, ws)| contains(ws, &owner));
            for (_, ws) in &others {
                rename_symbol(ws, &owner, old, new, &mut edits, Path::is_absolute)?;
            }
            checked.extend(others);
        }
    }

    let mut after = state.sources();
    let mut changes = Vec::new();
    for (path, (src, uses)) in &edits {
        let index = LineIndex::new(src);
        let mut text = src.clone();
        let mut ranges = Vec::new();
        for u in uses.iter().rev() {
            let name = if u.shorthand {
                format!("{old}: {new}")
            } else {
                new.to_owned()
            };
            text.replace_range(u.start..u.end, &name);
            let range = index.range(u.start, u.end);
            ranges.push(format!("{{\"range\":{range},\"newText\":{}}}", esc(&name)));
        }
        ranges.reverse();
        after.insert(path, text);
        changes.push(format!(
            "{}:[{}]",
            esc(&state.uri_of(path)),
            ranges.join(",")
        ));
    }
    let errors = |result: CheckResult| {
        let all = result.diagnostics.into_iter();
        let errors = all.filter(|d| d.severity == "ERROR");
        let mut errors: Vec<_> = errors.map(|d| (d.code, d.message)).collect();
        errors.sort();
        errors
    };
    for (path, before) in &checked {
        let before = check_module(&before.merged);
        if before.stopped {
            let place = path.display();
            return Err(format!("the types in '{place}' have no end"));
        }
        let after = check_module(&after.load(path)?.merged);
        let (before, after) = (errors(before), errors(after));
        let codes = |errors: &[(String, String)]| -> Vec<String> {
            errors.iter().map(|(code, _)| code.clone()).collect()
        };
        if codes(&before) != codes(&after) {
            let new = after.into_iter().find(|e| !before.contains(e));
            let why = new.map_or("its errors change".into(), |(_, message)| message);
            return Err(format!("the program would be wrong after it: {why}"));
        }
    }
    Ok(Some(format!("{{\"changes\":{{{}}}}}", changes.join(","))))
}

/// The offsets between which the item at `offset` lies.
fn item_around(m: &Module, offset: usize) -> (usize, usize) {
    let starts = m.items.iter().map(|item| item_span(item).start);
    let from = starts.clone().filter(|s| *s <= offset).max();
    let to = starts.filter(|s| *s > offset).min();
    (from.unwrap_or(0), to.unwrap_or(usize::MAX))
}

/// The module with the item that a use of `name` in `module` means.
pub(super) fn owner<'a>(
    names: &Names<'a>,
    module: &str,
    name: &str,
    meaning: &Option<Meaning>,
) -> Option<&'a str> {
    match meaning {
        Some(Meaning::Symbol(None)) => names.owner(module, name),
        Some(Meaning::Symbol(Some(prefix))) => names.owner(module, &format!("{prefix}::{name}")),
        _ => None,
    }
}

/// The file of `module`, which defines `name`, if a rename may change that.
fn owner_file(ws: &LoadedWorkspace, module: &str, name: &str) -> Result<PathBuf, String> {
    let (path, _, m) = &ws.files[module];
    let Some(item) = defines(m, name) else {
        return Err(format!("no module here defines '{name}'"));
    };
    if !path.is_absolute() {
        return Err(format!("'{name}' belongs to the standard library"));
    }
    match item {
        Item::Fn(_) if name == "main" => Err("a program starts at 'main'".into()),
        Item::ExternFn(_) => Err(format!("'{name}' is the name of a foreign function")),
        Item::Table(t) if t.durable => Err(format!("'{name}' is the name of a stored table")),
        _ => Ok(path.clone()),
    }
}

fn has_word(text: &str, name: &str) -> bool {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.split(|c| !is_name(c)).any(|word| word == name)
}

fn contains(ws: &LoadedWorkspace, file: &Path) -> bool {
    ws.files.values().any(|(path, ..)| path == file)
}

type Programs = Vec<(PathBuf, LoadedWorkspace)>;

/// The programs that start at another file and can contain `file`, and the text and the error of
/// each file with an import that cannot be loaded.
fn other_programs(
    state: &LspState,
    uri: &str,
    file: &Path,
) -> Result<(Programs, Vec<(String, String)>), String> {
    let sources = state.sources();
    let (mut programs, mut broken) = (Vec::new(), Vec::new());
    for path in other_files(state, uri, file)? {
        let text = sources.read(&path).unwrap_or_default();
        if path != file && !text.contains("import") {
            continue;
        }
        match sources.load(&path) {
            Ok(ws) => programs.push((path, ws)),
            Err(e) => broken.push((text, e.message)),
        }
    }
    Ok((programs, broken))
}

/// The files that can use a symbol of `owner`: those of its project and of the open folders.
/// Without a project, those next to it and those above that name the way down to it.
fn other_files(state: &LspState, uri: &str, owner: &Path) -> Result<Vec<PathBuf>, String> {
    let here = state.path_of(uri);
    let sources = state.sources();
    let mut files: Vec<PathBuf> = state.docs.keys().map(|uri| state.path_of(uri)).collect();
    for root in state.roots.iter().filter(|root| root.is_dir()) {
        files.extend(walk_ax_files(root)?);
    }
    for file in [owner, &here] {
        let folders = || file.ancestors().skip(1);
        let projects = folders().filter(|d| d.join("axiom.toml").is_file());
        if let Some(project) = projects.last() {
            files.extend(walk_ax_files(project)?);
            continue;
        }
        let mut below = None;
        for folder in folders() {
            let names_below = |path: &Path| {
                below.is_none_or(|name| has_word(&sources.read(path).unwrap_or_default(), name))
            };
            let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
            let paths = entries.map(|entry| entry.path());
            let programs = paths.filter(|p| p.extension().is_some_and(|e| e == "ax"));
            files.extend(programs.filter(|path| names_below(path)));
            below = Some(folder.file_name().and_then(|n| n.to_str()).unwrap_or(""));
        }
    }
    files = files.iter().map(|path| canonical(path)).collect();
    files.sort();
    files.dedup();
    files.retain(|path| *path != here);
    Ok(files)
}

pub(crate) fn fresh_parameter(declaration: &str, name: &str) -> Result<bool, String> {
    Ok(is_valid_rename_ident(name) && occurrences(declaration, name)?.is_empty())
}

/// Resolve against the supplied graph only. Virtual user paths are relative.
pub(crate) fn virtual_rename(
    ws: &LoadedWorkspace,
    file: &Path,
    old: &str,
    new: &str,
    editable: impl Fn(&Path) -> bool,
) -> Result<BTreeMap<PathBuf, String>, String> {
    if !is_valid_rename_ident(old)
        || !is_valid_rename_ident(new)
        || is_type_name(old) != is_type_name(new)
    {
        return Err("expected valid names of the same identifier class".into());
    }
    let mut edits = Edits::new();
    rename_symbol(ws, file, old, new, &mut edits, editable)?;
    edits
        .into_iter()
        .map(|(path, (mut src, found))| {
            for u in found.iter().rev() {
                if u.shorthand {
                    return Err("cannot migrate a shorthand field".into());
                }
                src.replace_range(u.start..u.end, new);
            }
            Ok((path, src))
        })
        .collect()
}

/// Add each use of `old`, which `file` defines, in the files of `ws`.
fn rename_symbol(
    ws: &LoadedWorkspace,
    file: &Path,
    old: &str,
    new: &str,
    edits: &mut Edits,
    editable: impl Fn(&Path) -> bool,
) -> Result<(), String> {
    let names = ws.names();
    for (module, (path, src, _)) in &ws.files {
        let place = path.display();
        if !occurrences(src, new)?.is_empty() {
            return Err(format!("'{new}' is already used in '{place}'"));
        }
        if edits.contains_key(path) || !src.contains(old) {
            continue;
        }
        let found = uses(src, old, Some((ws, module)))?;
        if found.iter().any(|u| u.meaning.is_none()) {
            return Err(format!(
                "it is not clear what each '{old}' means in '{place}'"
            ));
        }
        let found: Vec<Use> = found
            .into_iter()
            .filter(|u| {
                let owner = owner(&names, module, old, &u.meaning);
                owner.is_some_and(|owner| ws.files[owner].0 == *file)
            })
            .collect();
        if !found.is_empty() && !editable(path) {
            return Err(format!("the standard library uses '{old}'"));
        }
        if !found.is_empty() {
            edits.insert(path.clone(), (src.clone(), found));
        }
    }
    Ok(())
}
