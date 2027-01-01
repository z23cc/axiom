//! `Some(x)`, `None`, `Ok(x)` and `Err(e)`, as values and as `match` patterns.
//!
//! The parser does not know the type arguments of these, so this pass writes them out:
//! `Some(x)` becomes `new Option<u64>.Some { value: x }`, and the arm `Some(v) => v + 1` becomes
//! `Option<u64>.Some as v => v.value + 1`. It runs as the last step of linking the standard library,
//! so the checker, the prover and every engine only see the full syntax.
//!
//! A type that is not known yet is a variable `?n`, a name that a program cannot write. The place
//! of a value, the value in it and the other branches of an `if` or `match` all decide it. What a
//! statement leaves open is an error: a later use of a variable never decides its type.
//!
//! The place also decides that `0 - 7` is signed. It becomes `-7` where the program needs an `i64`.

mod elements;
mod options;
mod places;
mod sites;
mod texts;
pub(crate) use texts::no_byte;

use crate::ast::*;
use crate::opt::contracts::Refinements;
use crate::opt::generic_types::{parse_generic_inst_str, subst_type_expr, unlabelled};
use crate::opt::walk::each_enum;
use crate::parser::stable_operand;
use crate::verify::builtins::{is_module, lookup};
use crate::verify::check::{Diagnostic, parse_channel_elem_ty, parse_map_kv_tys};
use crate::verify::expr_ty::{
    DeclaredTypes, TryKind, VarTy, closure_sig, hides_fn, pipeline_elem_ty, vec_elem_arg,
    vec_elem_ty,
};
pub(crate) use options::unmark_option_reads;
use places::{Callee, Known, let_stmt, read_field};
pub(crate) use places::{check_places, is_compound_part};
pub(crate) use sites::{Holds, Sites, site_types};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
pub(crate) use texts::{
    Demand, demand, helper_of, is_demanding, is_text_call, method_of, outside_read, outside_source,
};

/// Not the start of a name that a program can write.
const PATTERN: &str = "$Shorthand";

/// The enum that the shorthand `name` makes a value of.
pub(crate) fn enum_of(name: &str) -> Option<&'static str> {
    match name {
        "Some" | "None" => Some("Option"),
        "Ok" | "Err" => Some("Result"),
        _ => None,
    }
}

/// The pattern `name(bind)` for a shorthand `name`. Only `desugar` finds its type.
pub(crate) fn pattern(kind: &str, name: String, bind: Option<String>) -> Pattern {
    Pattern::Variant {
        payload: bind.is_some(),
        typestate: format!("{PATTERN}{kind}"),
        variant: name,
        bind,
    }
}

/// The enum of a pattern that `pattern` made.
pub(crate) fn pattern_enum(typestate: &str) -> Option<&str> {
    typestate.strip_prefix(PATTERN)
}

/// Replaces every shorthand in `m`, which must have `Option` and `Result` linked. One that is
/// wrong still becomes a value of some type, so that the module can be checked further.
pub(crate) fn desugar(m: &mut Module) -> Vec<Diagnostic> {
    desugar_with(m, &Decls::of(m))
}

fn desugar_with(m: &mut Module, decls: &Decls) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for item in &mut m.items {
        match item {
            Item::Fn(f) => desugar_fn(decls, f, None, &mut diagnostics),
            Item::Impl(im) => {
                let this = (
                    TypeExpr::Named(im.target_ty.clone()),
                    im.type_params.clone(),
                );
                for f in &mut im.methods {
                    desugar_fn(decls, f, Some(&this), &mut diagnostics);
                }
            }
            Item::Test(t) => {
                if decls.sites.is_none() && !block_has_shorthand(&mut t.body) {
                    continue;
                }
                let mut pass = Desugar::new(decls, format!("test::{}", t.name), None);
                pass.block(&mut t.body, None);
                pass.settle(0);
                pass.write_types(&mut t.body);
                diagnostics.append(&mut pass.diagnostics);
            }
            Item::TypeAlias(t) => {
                if decls.sites.is_none() && !has_shorthand(&mut t.predicate) {
                    continue;
                }
                let mut pass = Desugar::new(decls, t.name.clone(), None);
                pass.bind("self", Some(t.base_ty.clone()));
                pass.expr(&mut t.predicate, Some(&TypeExpr::Bool));
                pass.settle(0);
                pass.write_types_in(&mut t.predicate);
                diagnostics.append(&mut pass.diagnostics);
            }
            // These have no expressions.
            Item::Struct(_)
            | Item::Table(_)
            | Item::Typestate(_)
            | Item::Effect(_)
            | Item::ExternFn(_)
            | Item::Trait(_) => {}
        }
    }
    diagnostics
}

/// `this` has the type and the type parameters of the `impl` of `f`.
fn desugar_fn(
    decls: &Decls,
    f: &mut FnDef,
    this: Option<&(TypeExpr, Vec<String>)>,
    out: &mut Vec<Diagnostic>,
) {
    let mut found = block_has_shorthand(&mut f.body);
    for e in contract(f) {
        found |= has_shorthand(e);
    }
    if !found && decls.sites.is_none() {
        return;
    }
    let impl_params = this.map_or(Vec::new(), |(_, params)| params.clone());
    let this: Subst = this
        .map(|(ty, _)| ("Self".into(), ty.clone()))
        .into_iter()
        .collect();
    let ret = subst_type_expr(&f.ret_ty, &this);
    let mut pass = Desugar::new(decls, f.name.clone(), Some(ret.clone()));
    pass.type_params.clone_from(&f.type_params);
    pass.impl_params = impl_params;
    for p in &f.params {
        pass.declare(&p.name, Some(subst_type_expr(&p.ty, &this)));
    }
    for e in f.requires.iter_mut() {
        pass.expr(e, Some(&TypeExpr::Bool));
        pass.settle(0);
    }
    if let Some(e) = &mut f.decreases {
        pass.expr(e, None);
        pass.settle(0);
    }
    let params = pass.env.len();
    if let Some(name) = &f.ensures_bind {
        pass.bind(name, Some(ret.clone()));
    }
    for e in &mut f.ensures {
        pass.expr(e, Some(&TypeExpr::Bool));
        pass.settle(0);
    }
    pass.env.truncate(params);
    pass.block(&mut f.body, Some(&ret));
    pass.settle(0);
    for e in contract(f) {
        pass.write_types_in(e);
    }
    pass.write_types(&mut f.body);
    out.append(&mut pass.diagnostics);
}

fn contract(f: &mut FnDef) -> impl Iterator<Item = &mut Expr> {
    let ends = f.decreases.iter_mut();
    f.requires.iter_mut().chain(&mut f.ensures).chain(ends)
}

type Subst = BTreeMap<String, TypeExpr>;

struct Signature {
    type_params: Vec<String>,
    /// Without the `self` of a method.
    params: Vec<TypeExpr>,
    ret: TypeExpr,
}

impl Signature {
    fn of(f: &FnDef) -> Self {
        Signature {
            type_params: f.type_params.clone(),
            params: f.params.iter().map(|p| p.ty.clone()).collect(),
            ret: f.ret_ty.clone(),
        }
    }

    fn of_method(f: &FnDef) -> Self {
        let mut sig = Self::of(f);
        if f.params.first().is_some_and(|p| p.name == "self") {
            sig.params.remove(0);
        }
        sig
    }
}

struct Method {
    /// `Box<T>` in `impl<T> Get for Box<T>`.
    target: TypeExpr,
    type_params: Vec<String>,
    sig: Signature,
    writes_self: bool,
}

struct Variants {
    type_params: Vec<String>,
    is_linear: bool,
    variants: Vec<StateVariant>,
}

/// What the module declares, by name. `methods` has the name of the type without its arguments.
struct Decls {
    types: DeclaredTypes,
    fns: BTreeMap<String, Signature>,
    methods: BTreeMap<(String, String), Vec<Method>>,
    structs: BTreeMap<String, (Vec<String>, Vec<FieldDef>)>,
    enums: BTreeMap<String, Variants>,
    tables: BTreeMap<String, Vec<FieldDef>>,
    /// What `site_types` collects.
    sites: Option<RefCell<Sites>>,
}

fn base_name(ty: &str) -> &str {
    ty.split('<').next().unwrap_or(ty).trim()
}

impl Decls {
    fn of(m: &Module) -> Self {
        let mut decls = Decls {
            types: DeclaredTypes::of(m),
            fns: BTreeMap::new(),
            methods: BTreeMap::new(),
            structs: BTreeMap::new(),
            enums: BTreeMap::new(),
            tables: BTreeMap::new(),
            sites: None,
        };
        for item in &m.items {
            match item {
                Item::Fn(f) => {
                    decls.fns.insert(f.name.clone(), Signature::of(f));
                }
                Item::Impl(im) => {
                    for f in &im.methods {
                        let key = (base_name(&im.target_ty).to_string(), f.name.clone());
                        let first = f.params.first();
                        decls.methods.entry(key).or_default().push(Method {
                            target: TypeExpr::Named(im.target_ty.clone()),
                            type_params: im.type_params.clone(),
                            sig: Signature::of_method(f),
                            writes_self: first
                                .is_some_and(|p| p.name == "self" && p.mode == ParamMode::Mut),
                        });
                    }
                }
                Item::Struct(s) => {
                    let def = (s.type_params.clone(), s.fields.clone());
                    decls.structs.insert(s.name.clone(), def);
                }
                Item::Typestate(t) => {
                    let def = Variants {
                        type_params: t.type_params.clone(),
                        is_linear: t.is_linear,
                        variants: t.variants.clone(),
                    };
                    decls.enums.insert(t.name.clone(), def);
                }
                Item::Table(t) => {
                    decls.tables.insert(t.name.clone(), t.fields.clone());
                }
                _ => {}
            }
        }
        decls
    }

    /// The type that a place for `ty` has: the enum of a variant, and one spelling for
    /// `Option<Point>`, which parses like the state `Payment<Pending>`.
    fn place_ty(&self, ty: &TypeExpr) -> TypeExpr {
        match ty {
            TypeExpr::Typestate(name, variant) => {
                let def = self.enums.get(base_name(name));
                match def.filter(|d| d.variants.iter().any(|v| v.name == *variant)) {
                    Some(def) if def.is_linear => ty.clone(),
                    Some(_) => TypeExpr::Named(name.clone()),
                    None => TypeExpr::Named(format!("{name}<{variant}>")),
                }
            }
            _ => ty.clone(),
        }
    }
}

/// The variables in `ty`.
fn open_vars(ty: &TypeExpr) -> Vec<usize> {
    let text = ty.display();
    let after = text.split('?').skip(1);
    let digits = |s: &str| {
        let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        s[..end].parse().ok()
    };
    after.filter_map(digits).collect()
}

fn as_var(ty: &TypeExpr) -> Option<usize> {
    match ty {
        TypeExpr::Named(name) => name.strip_prefix('?')?.parse().ok(),
        _ => None,
    }
}

fn var(id: usize) -> TypeExpr {
    TypeExpr::Named(format!("?{id}"))
}

/// A function type for inference, which does not look at effects.
fn fn_type(params: &[TypeExpr], ret: &TypeExpr) -> TypeExpr {
    TypeExpr::Fn {
        params: params.to_vec(),
        ret: Box::new(ret.clone()),
        uses: Vec::new(),
    }
}

#[derive(Default)]
struct TypeVar {
    ty: Option<TypeExpr>,
    /// `ty` is the `u64` of a literal such as `0`, which is also an `i64`.
    literal: bool,
}

/// A shorthand whose type can still be open.
struct Open {
    name: String,
    ty: TypeExpr,
    span: Span,
    is_pattern: bool,
}

struct Desugar<'a> {
    decls: &'a Decls,
    symbol: String,
    ret: Option<TypeExpr>,
    /// The variables in scope, innermost last. `None` is an unknown type.
    env: Vec<(String, Option<TypeExpr>)>,
    vars: Vec<TypeVar>,
    open: Vec<Open>,
    diagnostics: Vec<Diagnostic>,
    /// Set by `check_places`, which runs when no shorthand is left.
    refinements: Option<&'a Refinements>,
    type_params: Vec<String>,
    /// The type parameters of the `impl` around the function.
    impl_params: Vec<String>,
    /// What to do right before and right after the current statement.
    before: Vec<Stmt>,
    after: Vec<Stmt>,
    /// The checks of the places that the current call writes to.
    written: Vec<Stmt>,
}

/// A variable that stands for operand `nth` of an expression, in place of the expression itself.
fn operand(nth: usize) -> Expr {
    Expr::Var(format!("?operand{nth}"), Span::default())
}

fn operand_args(first: usize, count: usize) -> Vec<CallArg> {
    (first..first + count)
        .map(|n| CallArg::read(operand(n)))
        .collect()
}

fn operand_block(nth: usize) -> Block {
    Block {
        stmts: Vec::new(),
        tail: Some(Box::new(operand(nth))),
        span: Span::default(),
    }
}

impl<'a> Desugar<'a> {
    fn new(decls: &'a Decls, symbol: String, ret: Option<TypeExpr>) -> Self {
        Desugar {
            decls,
            symbol,
            ret,
            env: Vec::new(),
            vars: Vec::new(),
            open: Vec::new(),
            diagnostics: Vec::new(),
            refinements: None,
            type_params: Vec::new(),
            impl_params: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            written: Vec::new(),
        }
    }

    fn error(&mut self, code: &str, span: Span, message: String, suggestion: String) {
        self.diagnostics.push(Diagnostic {
            code: code.into(),
            severity: "ERROR".into(),
            symbol: self.symbol.clone(),
            line: span.line,
            col: span.col,
            message,
            suggestions: vec![suggestion],
            quick_fix: None,
            auto_patches: Vec::new(),
        });
    }

    /// Brings a variable into scope whose type the program writes.
    fn declare(&mut self, name: &str, ty: Option<TypeExpr>) {
        self.env.push((name.into(), ty));
    }

    fn bind(&mut self, name: &str, ty: Option<TypeExpr>) {
        self.declare(name, ty.map(|ty| self.bare(ty)));
    }

    fn in_scope(&self, name: &str) -> VarTy {
        let (_, ty) = self.env.iter().rev().find(|(n, _)| n == name)?;
        Some(ty.as_ref().map(|ty| self.known(ty)))
    }

    fn is_shorthand_value(e: &Expr) -> bool {
        matches!(e, Expr::Var(name, _) | Expr::Call { callee: name, .. } if enum_of(name).is_some())
    }

    // Types.

    fn fresh(&mut self) -> TypeExpr {
        self.vars.push(TypeVar::default());
        var(self.vars.len() - 1)
    }

    fn fresh_args(&mut self, type_params: &[String]) -> Subst {
        type_params
            .iter()
            .map(|tp| (tp.clone(), self.fresh()))
            .collect()
    }

    /// `ty` with what is known about its variables.
    fn known(&self, ty: &TypeExpr) -> TypeExpr {
        let known = open_vars(ty).into_iter().filter_map(|id| {
            let bound = self.vars[id].ty.as_ref()?;
            Some((format!("?{id}"), self.known(bound)))
        });
        let known: Subst = known.collect();
        if known.is_empty() {
            return ty.clone();
        }
        subst_type_expr(ty, &known)
    }

    /// The type that the variable `ty` stands for, and the last variable on the way there.
    fn follow(&self, ty: &TypeExpr) -> (TypeExpr, Option<usize>) {
        let mut ty = ty.clone();
        let mut last = None;
        while let Some(id) = as_var(&ty) {
            last = Some(id);
            match &self.vars[id].ty {
                Some(next) => ty = next.clone(),
                None => break,
            }
        }
        (self.decls.place_ty(&ty), last)
    }

    /// Decides open variables so that `a` and `b` are the same type. Other differences are for
    /// the checker, which knows all conversions.
    fn unify(&mut self, a: &TypeExpr, b: &TypeExpr) {
        let (a, last_a) = self.follow(a);
        let (b, last_b) = self.follow(b);
        if last_a.is_some() && last_a == last_b {
            return;
        }
        if let Some(id) = as_var(&a) {
            // The link keeps a literal open for `i64`.
            return self.decide(id, last_b.map_or(b, var));
        }
        if let Some(id) = as_var(&b) {
            return self.decide(id, last_a.map_or(a, var));
        }
        for (last, own, other) in [(last_a, &a, &b), (last_b, &b, &a)] {
            let literal = last.filter(|&id| self.vars[id].literal);
            if let (Some(id), TypeExpr::U64, TypeExpr::I64) = (literal, own, other) {
                self.vars[id] = TypeVar {
                    ty: Some(TypeExpr::I64),
                    literal: false,
                };
                return;
            }
        }
        let parts = |ty: &TypeExpr| match ty {
            TypeExpr::Secret(_, inner) => Some(("Secret".into(), vec![(**inner).clone()])),
            TypeExpr::Tainted(inner) => Some(("Tainted".into(), vec![(**inner).clone()])),
            TypeExpr::Named(name) => parse_generic_inst_str(name),
            _ => ty.fn_signature().map(|(mut params, ret)| {
                params.push(ret);
                ("Fn".into(), params)
            }),
        };
        if let (Some((base_a, args_a)), Some((base_b, args_b))) = (parts(&a), parts(&b))
            && base_a == base_b
            && args_a.len() == args_b.len()
        {
            for (a, b) in args_a.iter().zip(&args_b) {
                self.unify(a, b);
            }
        }
    }

    fn decide(&mut self, id: usize, ty: TypeExpr) {
        // No type contains itself.
        if !open_vars(&self.known(&ty)).contains(&id) {
            self.vars[id].ty = Some(ty);
        }
    }

    /// `Option` or `Result` with open type arguments, if the program did not define another one.
    fn fresh_enum(&mut self, name: &str) -> Option<(TypeExpr, TryKind)> {
        let params = self.decls.enums.get(name)?.type_params.len();
        let args: Vec<_> = (0..params).map(|_| self.fresh().display()).collect();
        let ty = TypeExpr::Named(if args.is_empty() {
            name.into()
        } else {
            format!("{name}<{}>", args.join(","))
        });
        let kind = self.decls.types.classify_try_ty(&ty)?;
        Some((ty, kind))
    }

    /// What `ty` is as an `Option` or `Result`.
    fn classify(&self, ty: &TypeExpr) -> Option<TryKind> {
        let (ty, _) = self.follow(ty);
        self.decls.types.classify_try_ty(&ty)
    }

    /// Every type that the shorthand `name` can have in a place of type `place`. Only a union has
    /// more than one, and then the first of them is no better than the others.
    fn candidates(&self, name: &str, place: &TypeExpr) -> Vec<TryKind> {
        fn add(pass: &Desugar, wanted: Option<&str>, ty: &TypeExpr, found: &mut Vec<TryKind>) {
            let (ty, _) = pass.follow(ty);
            if let TypeExpr::Union(types) = pass.decls.types.resolve(&ty) {
                types.iter().for_each(|ty| add(pass, wanted, ty, found));
            } else if let Some(kind) = pass.classify(&ty)
                && wanted == Some(kind_enum(&kind))
                && !found.contains(&kind)
            {
                found.push(kind);
            }
        }
        let mut found = Vec::new();
        add(self, enum_of(name), place, &mut found);
        found
    }

    /// Whether a place of type `want` takes a value of type `found`: `Some(false)` if the value is
    /// converted, and `Some(true)` if it is of that type or can still become it.
    fn fits(&self, found: &TypeExpr, want: &TypeExpr) -> Option<bool> {
        let (found, last) = self.follow(found);
        let (want, _) = self.follow(want);
        if as_var(&found).is_some() || as_var(&want).is_some() {
            return Some(true);
        }
        match (&found, &want) {
            (TypeExpr::Secret(_, a), TypeExpr::Secret(_, b))
            | (TypeExpr::Tainted(a), TypeExpr::Tainted(b)) => return self.fits(a, b),
            (TypeExpr::Secret(..) | TypeExpr::Tainted(_), _) | (_, TypeExpr::Secret(..)) => {
                return None;
            }
            (_, TypeExpr::Tainted(want)) => return self.fits(&found, want).map(|_| false),
            _ => {}
        }
        let types = &self.decls.types;
        let found = self.decls.place_ty(types.resolve(&found));
        let want = self.decls.place_ty(types.resolve(&want));
        if found == want {
            return Some(true);
        }
        let is_same = |a: &TypeExpr, b: &TypeExpr| self.fits(a, b) == Some(true);
        match (&found, &want) {
            (_, TypeExpr::Union(types)) => {
                return types.iter().filter_map(|ty| self.fits(&found, ty)).max();
            }
            (TypeExpr::U64, TypeExpr::I64) => {
                return Some(last.is_some_and(|id| self.vars[id].literal));
            }
            _ => {}
        }
        if let (Some(a), Some(b)) = (self.elem_ty(&found), self.elem_ty(&want)) {
            return is_same(&a, &b).then_some(true);
        }
        if let (Some((a, _)), Some((b, _))) = (closure_sig(&found), closure_sig(&want)) {
            return (a.len() == b.len()).then_some(true);
        }
        let parts = |ty: &TypeExpr| parse_generic_inst_str(&ty.display());
        let ((base_a, args_a), (base_b, args_b)) = (parts(&found)?, parts(&want)?);
        let same = base_a == base_b
            && args_a.len() == args_b.len()
            && args_a.iter().zip(&args_b).all(|(a, b)| is_same(a, b));
        same.then_some(true)
    }

    /// The type of `e`, whose operands have the types `operands`.
    fn type_of(&self, e: &Expr, operands: &[Option<TypeExpr>]) -> Option<TypeExpr> {
        // `expr_ty` takes a name that it does not know for a type of its own, not for an open one.
        let decided = |ty: Option<TypeExpr>| ty.filter(|ty| as_var(ty).is_none());
        self.decls.types.expr_ty(e, &|name| match name
            .strip_prefix("?operand")
            .and_then(|n| n.parse::<usize>().ok())
        {
            Some(nth) => Some(decided(operands[nth].as_ref().map(|ty| self.known(ty)))),
            None => self.in_scope(name).map(decided),
        })
    }

    /// `ty` in a message, with `_` for what is not known.
    fn shown(&self, ty: &TypeExpr) -> String {
        let ty = self.known(ty);
        let blank = |id| (format!("?{id}"), TypeExpr::Named("_".into()));
        subst_type_expr(&ty, &open_vars(&ty).into_iter().map(blank).collect()).display()
    }

    /// Ends the statement that began when there were `start` open shorthands.
    fn settle(&mut self, start: usize) {
        for open in self.open.split_off(start) {
            let ty = self.known(&open.ty);
            let vars = open_vars(&ty);
            if vars.is_empty() {
                continue;
            }
            let shown = self.shown(&ty);
            for id in vars {
                self.vars[id].ty = Some(TypeExpr::U64);
            }
            let name = &open.name;
            let (message, suggestion) = if open.is_pattern {
                (
                    format!("cannot infer the type that pattern `{name}` matches: {shown}"),
                    format!("give the matched value a type, or write `{shown}.{name}`"),
                )
            } else {
                (
                    format!("cannot infer the type of `{name}`: {shown}"),
                    format!(
                        "annotate the type, as in `let x: {shown} = ...`, or write `{shown}.{name}`"
                    ),
                )
            };
            self.error("CANNOT_INFER_TYPE", open.span, message, suggestion);
        }
    }

    // Statements.

    /// The type of the value of `b`.
    fn block(&mut self, b: &mut Block, expected: Option<&TypeExpr>) -> Option<TypeExpr> {
        let outer = self.env.len();
        self.stmts(&mut b.stmts);
        let ty = match &mut b.tail {
            Some(tail) => self.expr(tail, expected),
            None => Some(TypeExpr::Unit),
        };
        self.env.truncate(outer);
        ty
    }

    fn loop_body(&mut self, name: &str, ty: Option<TypeExpr>, body: &mut Block) {
        self.bind(name, ty);
        self.block(body, None);
        self.env.pop();
    }

    fn stmt(&mut self, stmt: &mut Stmt) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let start = self.open.len();
                let is_shorthand = Self::is_shorthand_value(value);
                let found = self.expr(value, ty.as_ref());
                self.settle(start);
                if let Some(ty) = ty {
                    self.check_variable(name, value, ty, found.as_ref());
                    self.declare(name, Some(ty.clone()));
                    return;
                }
                let found = found.map(|ty| self.known(&ty));
                if is_vec_new(value) {
                    self.note_elements(value.span(), &TypeExpr::U64);
                }
                if is_shorthand {
                    // Without it, the variable could only hold this variant.
                    *ty = found.clone();
                }
                self.bind(name, found);
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                let place = match target {
                    LValue::Var(name, _) => self.in_scope(name).flatten(),
                    LValue::Field { base, field, span } => {
                        let place = Expr::FieldAccess {
                            expr: Box::new(Expr::Var(base.clone(), *span)),
                            field: field.clone(),
                            span: *span,
                        };
                        self.type_of(&place, &[])
                    }
                    LValue::TableField {
                        table, key, field, ..
                    } => {
                        self.expr(key, None);
                        self.decls.types.field(table, field).cloned()
                    }
                    LValue::Index { base, index, span } => {
                        self.note_variable(*span, base);
                        let key = self.map_key(base);
                        self.place(index, key.as_ref(), Known::ToRunOnly);
                        let place = Expr::TableIndex {
                            table: base.clone(),
                            key: Box::new(Expr::UnitLit(*span)),
                            span: *span,
                        };
                        self.type_of(&place, &[])
                    }
                };
                let found = self.expr(value, place.as_ref());
                self.check_assigned(target, op, value, [place, found], *span);
            }
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    let ret = self.ret.clone();
                    self.place(value, ret.as_ref(), Known::ToProof);
                }
            }
            Stmt::Fail { message, .. } => {
                if let Some(message) = message {
                    self.expr(message, Some(&TypeExpr::Str));
                }
            }
            Stmt::If {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, Some(&TypeExpr::Bool));
                self.block(then_blk, None);
                if let Some(else_blk) = else_blk {
                    self.block(else_blk, None);
                }
            }
            Stmt::While {
                cond,
                invariants,
                decreases,
                body,
                ..
            } => {
                for e in std::iter::once(cond).chain(invariants) {
                    self.expr(e, Some(&TypeExpr::Bool));
                }
                if let Some(e) = decreases {
                    self.expr(e, None);
                }
                self.block(body, None);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            }
            | Stmt::ParFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.expr(start, None);
                self.expr(end, None);
                let ty = self.decls.types.range_ty(start, end, &|n| self.in_scope(n));
                if self.is_signed(&ty) {
                    make_signed(start);
                    make_signed(end);
                }
                self.loop_body(var, Some(ty), body);
            }
            Stmt::ForIn {
                var, iter, body, ..
            } => {
                let ty = self.expr(iter, None).map(|ty| self.known(&ty));
                let elem = ty.as_ref().and_then(|ty| self.elem_ty(ty));
                self.loop_body(var, elem, body);
            }
            Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
                self.block(body, None);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::ExprStmt { expr, .. } => {
                self.expr(expr, None);
            }
        }
    }

    /// The type of a key of the map in the variable `name`.
    fn map_key(&self, name: &str) -> Option<TypeExpr> {
        let ty = self.in_scope(name).flatten()?;
        match self.decls.types.resolve(&ty) {
            TypeExpr::Named(n) => Some(parse_map_kv_tys(n)?.0),
            _ => None,
        }
    }

    fn elem_ty(&self, container: &TypeExpr) -> Option<TypeExpr> {
        let ty = self.decls.types.resolve(container);
        match ty {
            TypeExpr::Named(name) => vec_elem_ty(name).or_else(|| pipeline_elem_ty(ty)),
            _ => None,
        }
    }

    /// Whether `[key]` is an element of a value of type `ty`.
    fn has_elements(&self, ty: &TypeExpr) -> bool {
        let (ty, _) = self.follow(ty);
        matches!(self.decls.types.resolve(&ty), TypeExpr::Named(name)
            if matches!(base_name(name), "Vec" | "Map" | "StrMap"))
    }

    /// Whether `ty` is an enum, or a vector of them.
    fn holds_enum(&self, ty: &TypeExpr) -> bool {
        match self.decls.place_ty(self.decls.types.resolve(ty)) {
            TypeExpr::Typestate(name, _) => self.decls.enums.contains_key(base_name(&name)),
            TypeExpr::Named(name) if self.decls.enums.contains_key(base_name(&name)) => true,
            ty => self.elem_ty(&ty).is_some_and(|ty| self.holds_enum(&ty)),
        }
    }

    // Expressions.

    fn is_signed(&self, ty: &TypeExpr) -> bool {
        self.decls.types.is_i64(&self.known(ty))
    }

    /// Replaces the shorthands in `e`, which is in a place of type `expected`. The result is the
    /// type of `e` itself, or `None` if it is not known.
    fn expr(&mut self, e: &mut Expr, expected: Option<&TypeExpr>) -> Option<TypeExpr> {
        let written = self.written.len();
        let is_signed_place = expected.is_some_and(|ty| self.is_signed(ty));
        if is_signed_place {
            make_signed(e);
        }
        let ty = self.expr_in_place(e, expected);
        if !is_signed_place && ty.as_ref().is_some_and(|ty| self.is_signed(ty)) {
            make_signed(e);
        }
        self.check_after(e, written, ty.as_ref());
        let ty = ty?;
        if let Some(expected) = expected {
            let known = [expected, &ty].iter().all(|ty| open_vars(ty).is_empty());
            if !known {
                let is_literal = match e {
                    Expr::IntLit(..) => true,
                    Expr::Binary { op, .. } => *op == BinOp::Sub && is_below_zero(e),
                    _ => false,
                };
                if ty == TypeExpr::U64 && is_literal {
                    self.vars.push(TypeVar {
                        ty: Some(TypeExpr::U64),
                        literal: true,
                    });
                    self.unify(expected, &var(self.vars.len() - 1));
                } else {
                    self.unify(expected, &ty);
                }
            }
        }
        Some(ty)
    }

    fn args(
        &mut self,
        args: &mut [CallArg],
        params: &[TypeExpr],
        callee: Callee,
    ) -> Vec<Option<TypeExpr>> {
        // The values decide what a closure gets.
        let mut types = vec![None; args.len()];
        for closures in [false, true] {
            for (nth, arg) in args.iter_mut().enumerate() {
                if matches!(arg.expr, Expr::Closure { .. }) == closures {
                    types[nth] = self.expr(&mut arg.expr, params.get(nth));
                }
            }
        }
        // A later argument can decide a type parameter of the function.
        for (arg, param) in args.iter_mut().zip(params) {
            if self.is_signed(param) {
                make_signed(&mut arg.expr);
            }
        }
        self.check_args(callee, args, params, &types);
        types
    }

    fn expr_in_place(&mut self, e: &mut Expr, expected: Option<&TypeExpr>) -> Option<TypeExpr> {
        let span = e.span();
        if matches!(e, Expr::MethodCall { receiver, .. } if receiver == "None") {
            let Expr::MethodCall { method, args, .. } = std::mem::replace(e, Expr::UnitLit(span))
            else {
                unreachable!()
            };
            *e = Expr::MethodCallExpr {
                receiver: Box::new(Expr::Var("None".into(), span)),
                method,
                args,
                span,
            };
        }
        self.check_text_operation(e);
        self.read_outside(e);
        if let Some(ty) = self.find_in_pipeline(e) {
            return Some(ty);
        }
        match e {
            Expr::Var(name, _) if enum_of(name).is_some() => {
                let name = std::mem::take(name);
                return self.construct(e, name, None, span, expected);
            }
            Expr::Call { callee, args, .. } if enum_of(callee).is_some() => {
                let (name, args) = (std::mem::take(callee), std::mem::take(args));
                return self.construct(e, name, Some(args), span, expected);
            }
            _ => {}
        }
        if let Expr::MethodCall { receiver: name, .. } | Expr::TableIndex { table: name, .. } = e {
            self.note_variable(span, name);
        }
        if let Expr::MethodCall { receiver, .. } = e
            && let Some(ty) = self.in_scope(receiver).flatten()
            && let Some(ty) = self
                .text_call(e, Some(&ty))
                .or_else(|| self.option_read_in_impl(e, &ty))
        {
            return Some(ty);
        }
        match e {
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Hole { .. } => self.type_of(e, &[]),
            Expr::Var(name, _) => match (self.in_scope(name), self.decls.fns.get(name.as_str())) {
                (None, Some(sig)) => {
                    let args = self.fresh_args(&sig.type_params);
                    let ty = fn_type(&sig.params, &sig.ret);
                    Some(subst_type_expr(&ty, &args))
                }
                (ty, _) => ty.flatten(),
            },
            Expr::Old(inner, _) | Expr::Comptime { expr: inner, .. } => self.expr(inner, expected),
            Expr::Unary { op, expr, .. } => {
                let of = [self.expr(expr, None)];
                let shape = Expr::Unary {
                    op: *op,
                    expr: Box::new(operand(0)),
                    span,
                };
                self.type_of(&shape, &of)
            }
            Expr::Declassify { expr, .. } => {
                let ty = self.expr(expr, None)?;
                Some(self.known(&ty).declassified())
            }
            Expr::Sanitize { expr, .. } => {
                let ty = self.expr(expr, None)?;
                Some(self.known(&ty).sanitized())
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let side = match op {
                    BinOp::And | BinOp::Or => Some(TypeExpr::Bool),
                    BinOp::Eq | BinOp::Ne => Some(self.fresh()),
                    _ => None,
                };
                let of = [&mut *lhs, &mut *rhs].map(|e| self.expr(e, side.as_ref()));
                if op.is_comparison() && of.iter().flatten().any(|ty| self.is_signed(ty)) {
                    make_signed(lhs);
                    make_signed(rhs);
                }
                let shape = Expr::Binary {
                    op: *op,
                    lhs: Box::new(operand(0)),
                    rhs: Box::new(operand(1)),
                    span,
                };
                self.type_of(&shape, &of)
            }
            Expr::FieldAccess { expr, field, .. } => {
                let of = [self.expr(expr, None)];
                let shape = Expr::FieldAccess {
                    expr: Box::new(operand(0)),
                    field: field.clone(),
                    span,
                };
                self.type_of(&shape, &of)
            }
            Expr::TableIndex { table, key, .. } => {
                let of = self.map_key(table);
                self.expr(key, of.as_ref());
                let shape = Expr::TableIndex {
                    table: table.clone(),
                    key: Box::new(Expr::UnitLit(span)),
                    span,
                };
                self.type_of(&shape, &[])
            }
            Expr::Try { expr, .. } => {
                let place = self.tried_place(expected);
                let of = [self.expr(expr, place.as_ref())];
                self.check_early_return(expr, of[0].as_ref());
                let shape = Expr::Try {
                    expr: Box::new(operand(0)),
                    span,
                };
                self.type_of(&shape, &of)
            }
            Expr::StructLit { name, fields, .. } => self.struct_lit(name, fields, expected),
            Expr::VariantLit {
                typestate,
                variant,
                fields,
                ..
            } => {
                let decls = self.decls;
                let def = decls.enums.get(base_name(typestate));
                let args = parse_generic_inst_str(typestate).map(|(_, args)| args);
                let subst: Subst = match (def, args) {
                    (Some(def), Some(args)) => def.type_params.iter().cloned().zip(args).collect(),
                    _ => Subst::new(),
                };
                let variant_def =
                    def.and_then(|def| def.variants.iter().find(|v| v.name == *variant));
                self.fields(fields, variant_def.map_or(&[], |v| &v.fields), &subst);
                Some(TypeExpr::Typestate(typestate.clone(), variant.clone()))
            }
            Expr::VecLit { elems, ty, .. } => {
                // An inference variable can have been filled by a sibling branch. Only a
                // declared place can choose the representation of both branches.
                if let Some(place) = expected.filter(|t| open_vars(t).is_empty()) {
                    self.decls.types.type_vector_literal(ty, place);
                }
                let place = expected.map(|ty| self.known(ty));
                let declared = place.as_ref().and_then(|ty| self.elem_ty(ty));
                let is_declared = declared.is_some();
                let mut elem = declared.unwrap_or_else(|| self.fresh());
                let of: Vec<_> = (elems.iter_mut())
                    .map(|e| {
                        if is_declared {
                            return self.element(e, &elem);
                        }
                        let found = self.expr(e, Some(&elem));
                        let ty = self.bare(elem.clone());
                        self.check_value(e, &ty, found.as_ref(), Known::ToRunOnly);
                        found
                    })
                    .collect();
                if self.is_signed(&elem) {
                    elems.iter_mut().for_each(make_signed);
                }
                if !is_declared {
                    elem = self.bare(elem);
                } else if self.refinements.is_some() {
                    // The elements of a `Vec<u8>` are read as `u64`, but it is not a `Vec<u64>`.
                    return place.map(|ty| self.follow(&ty).0);
                }
                let (elem, _) = self.follow(&elem);
                if self.holds_enum(&elem) {
                    // `expr_ty` only has the elements that an engine can compile, and a plain
                    // `Vec` for others.
                    return Some(TypeExpr::Named(format!("Vec<{}>", elem.display())));
                }
                let shape = Expr::VecLit {
                    elems: (0..of.len()).map(operand).collect(),
                    ty: None,
                    span,
                };
                self.type_of(&shape, &of)
            }
            Expr::FormatStr { parts, .. } => {
                let mut of = Vec::new();
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        of.push(self.expr(e, None));
                    }
                }
                let parts = (0..of.len()).map(|nth| FormatPart::Expr(operand(nth)));
                let parts = parts.collect();
                self.type_of(&Expr::FormatStr { parts, span }, &of)
            }
            Expr::Call { callee, args, .. } => self.call(callee, args, expected, span),
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => match self.in_scope(receiver) {
                Some(ty) => {
                    self.settle_option_read(method, ty.as_ref());
                    let ty = self.method_call(ty, method, args, expected, span);
                    self.check_receiver(&Expr::Var(receiver.clone(), span), method);
                    ty
                }
                None => {
                    // A function of a module or of a type.
                    *method = source_method(method).into();
                    self.note_new_map(span, expected);
                    let ty = self.static_call(receiver, method, args, span);
                    self.empty_container(receiver, method, expected).or(ty)
                }
            },
            Expr::MethodCallExpr { receiver, .. } => {
                let ty = self.expr(receiver, None);
                self.note_value(span, ty.as_ref());
                if let Some(ty) = self.text_call(e, ty.as_ref()) {
                    return Some(ty);
                }
                if let Some(owner) = &ty
                    && let Some(ty) = self.option_read_in_impl(e, owner)
                {
                    return Some(ty);
                }
                let Expr::MethodCallExpr {
                    receiver,
                    method,
                    args,
                    ..
                } = e
                else {
                    unreachable!()
                };
                if let Some(of_container) = element_method(method)
                    && ty.as_ref().is_some_and(|ty| self.has_elements(ty))
                {
                    *method = of_container.into();
                }
                self.settle_option_read(method, ty.as_ref());
                let ty = self.method_call(ty, method, args, expected, span);
                self.check_receiver(receiver, method);
                ty
            }
            Expr::Closure { params, body, .. } => {
                let place = expected.map(|ty| self.known(ty));
                let sig = place.as_ref().and_then(TypeExpr::fn_signature);
                let outer = self.env.len();
                for (nth, name) in params.iter().enumerate() {
                    let ty = sig.as_ref().and_then(|(takes, _)| takes.get(nth));
                    self.bind(name, ty.cloned());
                }
                let ret = sig.as_ref().map(|(_, ret)| ret);
                let body_ty = self.place(body, ret, Known::ToRunOnly);
                self.env.truncate(outer);
                match (sig, body_ty) {
                    (Some((takes, _)), Some(ret)) => {
                        let ret = self.decls.place_ty(&self.known(&ret));
                        Some(fn_type(&takes, &ret))
                    }
                    _ => self.type_of(e, &[]),
                }
            }
            Expr::TierRpc { body, .. } => self.block(body, expected),
            Expr::IfExpr { .. } if e.as_block().is_some() => {
                let Expr::IfExpr { then_blk, .. } = e else {
                    unreachable!()
                };
                self.block(then_blk, expected)
            }
            Expr::IfExpr {
                cond,
                then_blk,
                else_blk,
                ..
            } => {
                self.expr(cond, Some(&TypeExpr::Bool));
                let place = expected.cloned().unwrap_or_else(|| self.fresh());
                let mut of = Vec::new();
                for blk in [then_blk, else_blk] {
                    let ty = self.block(blk, Some(&place));
                    if !block_always_terminates(blk) {
                        of.push(ty);
                    }
                }
                self.join(&of, place)
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let matched = self.expr(scrutinee, None);
                if let Some(matched) = &matched {
                    self.match_owners(arms, matched);
                }
                let place = expected.cloned().unwrap_or_else(|| self.fresh());
                let mut of = Vec::new();
                for arm in arms {
                    let ty = self.arm(arm, matched.as_ref(), &place);
                    if !expr_always_terminates(&arm.body) {
                        of.push(ty);
                    }
                }
                self.join(&of, place)
            }
            Expr::Handle {
                body, effect, arms, ..
            } => {
                let ty = self.expr(body, expected);
                for arm in arms {
                    let op = self.decls.types.effect_op(effect, &arm.op_name);
                    let outer = self.env.len();
                    for (nth, name) in arm.params.iter().enumerate() {
                        let param = op.and_then(|op| op.params.get(nth));
                        self.bind(name, param.map(|p| p.ty.clone()));
                    }
                    let ret = op.map(|op| &op.ret_ty);
                    self.place(&mut arm.body, ret, Known::ToRunOnly);
                    self.env.truncate(outer);
                }
                ty
            }
        }
    }

    /// The type of an `if` or `match` in `place` with branches of these types.
    fn join(&self, branches: &[Option<TypeExpr>], place: TypeExpr) -> Option<TypeExpr> {
        let is_open = |ty: &Option<TypeExpr>| {
            let ty = ty.as_ref().map(|ty| self.follow(ty).0);
            ty.is_some_and(|ty| as_var(&ty).is_some())
        };
        if !branches.is_empty() && branches.iter().all(is_open) {
            return Some(place);
        }
        let (last, rest) = branches.split_last()?;
        let mut joined = last.clone();
        for branch in rest.iter().rev() {
            let shape = Expr::IfExpr {
                cond: Box::new(Expr::BoolLit(true, Span::default())),
                then_blk: operand_block(0),
                else_blk: operand_block(1),
                span: Span::default(),
            };
            joined = self.type_of(&shape, &[branch.clone(), joined]);
        }
        let known = |ty: &Option<TypeExpr>| ty.as_ref().map(|ty| self.known(ty));
        if self.refinements.is_none() || rest.iter().all(|ty| known(ty) == known(last)) {
            return joined;
        }
        // Not each branch has the conditions of the others.
        joined.map(|ty| self.decls.types.without_aliases(&self.known(&ty)))
    }

    /// The place of the operand of `?`, whose value goes into `value`: the function decides which
    /// enum it is, and the type of an error.
    fn tried_place(&mut self, value: Option<&TypeExpr>) -> Option<TypeExpr> {
        let ret = self.ret.clone()?;
        let (name, ret_err) = match self.classify(&ret)? {
            TryKind::Option { .. } => ("Option", None),
            TryKind::Result { err_ty, .. } => ("Result", Some(err_ty)),
        };
        let (place, kind) = self.fresh_enum(name)?;
        let (TryKind::Option { ok_ty, .. } | TryKind::Result { ok_ty, .. }) = &kind;
        if let Some(value) = value {
            self.unify(ok_ty, value);
        }
        if let (TryKind::Result { err_ty, .. }, Some(ret_err)) = (&kind, ret_err) {
            self.unify(err_ty, &ret_err);
        }
        Some(place)
    }

    /// Makes `e` the value that the shorthand `name` with `args` stands for.
    fn construct(
        &mut self,
        e: &mut Expr,
        name: String,
        args: Option<Vec<CallArg>>,
        span: Span,
        expected: Option<&TypeExpr>,
    ) -> Option<TypeExpr> {
        let takes = usize::from(name != "None");
        if args.as_ref().map_or(0, Vec::len) != takes || (takes == 0 && args.is_some()) {
            let found = args.as_ref().map_or(0, Vec::len);
            let (message, suggestion) = if takes == 0 {
                ("`None` takes no arguments".into(), "write `None`".into())
            } else {
                (
                    format!("`{name}` takes 1 argument, found {found}"),
                    format!("write `{name}(value)`; use `()` or a tuple for no or several values"),
                )
            };
            self.error("ARG_COUNT_MISMATCH", span, message, suggestion);
        }
        let mut args = args;
        let expected = expected.map(|ty| self.follow(ty).0);
        let alternatives = expected.as_ref().map(|ty| self.candidates(&name, ty));
        // One place decides the type of the value in it. Of several, the value decides which.
        let mut found = None;
        if alternatives.is_some_and(|kinds| kinds.len() > 1)
            && let Some(value) = args.as_mut().and_then(|args| args.first_mut())
        {
            let ty = self.fresh();
            if matches!(&value.expr, Expr::VecLit { elems, .. } if elems.is_empty()) {
                // `[]` is a vector of anything.
                let vec = format!("Vec<{}>", self.fresh().display());
                self.unify(&ty, &TypeExpr::Named(vec));
            } else {
                self.expr(&mut value.expr, Some(&ty));
            }
            found = Some(ty);
        }
        let place = expected.as_ref();
        let Some((ty, kind)) = self.shorthand_ty(&name, place, found.as_ref(), false, span) else {
            *e = match args {
                Some(args) => Expr::Call {
                    callee: name,
                    args,
                    span,
                },
                None => Expr::Var(name, span),
            };
            return None;
        };
        self.open.push(Open {
            name: name.clone(),
            ty: ty.clone(),
            span,
            is_pattern: false,
        });
        let mut args = args.unwrap_or_default().into_iter();
        let mut fields = Vec::new();
        if let Some((field, payload)) = payload(&kind, &name) {
            let mut value = args.next().map_or(Expr::UnitLit(span), |arg| arg.expr);
            match &found {
                Some(found) => self.unify(found, payload),
                None => {
                    self.expr(&mut value, Some(payload));
                }
            }
            fields.push((field.to_string(), value));
        }
        for mut extra in args {
            self.expr(&mut extra.expr, None);
        }
        *e = Expr::VariantLit {
            typestate: enum_name(&kind).into(),
            variant: name,
            fields,
            span,
        };
        Some(ty)
    }

    /// The `Option` or `Result` that the shorthand `name` has in a place of type `place`, which can
    /// be a union. `value` is the type of the value in the shorthand, if it can decide between the
    /// types of a union. Reports a place that does not have exactly one type for the shorthand, and
    /// then the shorthand has a type of its own. `None` is for a program with an `Option` or
    /// `Result` that does not have these variants.
    fn shorthand_ty(
        &mut self,
        name: &str,
        place: Option<&TypeExpr>,
        value: Option<&TypeExpr>,
        is_pattern: bool,
        span: Span,
    ) -> Option<(TypeExpr, TryKind)> {
        let wanted = enum_of(name)?;
        let place = place.filter(|ty| as_var(ty).is_none());
        if let Some(place) = place {
            let mut kinds = self.candidates(name, place);
            if let Some(value) = value {
                let fit = |kind: &TryKind| self.fits(value, payload(kind, name)?.1);
                let best = kinds.iter().filter_map(fit).max();
                kinds.retain(|kind| best.is_some() && fit(kind) == best);
            }
            if let [kind] = &kinds[..] {
                return Some((TypeExpr::Named(enum_name(kind).into()), kind.clone()));
            }
            let found = self.shown(place);
            let (code, message, suggestion) = if !kinds.is_empty() {
                let types: Vec<_> = (kinds.iter())
                    .map(|kind| self.shown(&TypeExpr::Named(enum_name(kind).into())))
                    .collect();
                (
                    "CANNOT_INFER_TYPE",
                    format!(
                        "`{name}` is ambiguous in {found}: it can be of type {}",
                        types.join(" or ")
                    ),
                    format!("write the type out, as in `{}.{name}`", types[0]),
                )
            } else if is_pattern {
                (
                    "TYPE_MISMATCH",
                    format!("pattern `{name}` matches a value of type {wanted}, found {found}"),
                    format!("match on a value of type {wanted}"),
                )
            } else {
                let of = value.map_or(String::new(), |ty| format!(" of {}", self.shown(ty)));
                (
                    "TYPE_MISMATCH",
                    format!(
                        "expected {found}, found `{name}`{of}, which makes a value of type {wanted}"
                    ),
                    format!("give a value of type {found} here"),
                )
            };
            self.error(code, span, message, suggestion);
        }
        let Some((ty, kind)) =
            (self.fresh_enum(wanted)).filter(|(_, kind)| kind_enum(kind) == wanted)
        else {
            self.error(
                "TYPE_MISMATCH",
                span,
                format!("`{name}` needs an enum `{wanted}` with the variants of the standard one"),
                format!("write the enum out, as in `{wanted}.{name}`"),
            );
            return None;
        };
        if place.is_some() {
            // One error is enough for this shorthand.
            if let (Some(value), Some((_, payload))) = (value, payload(&kind, name)) {
                self.unify(payload, value);
            }
            for id in open_vars(&self.known(&ty)) {
                self.vars[id] = TypeVar {
                    ty: Some(TypeExpr::U64),
                    literal: true,
                };
            }
        }
        Some((ty, kind))
    }

    fn fields(&mut self, values: &mut [(String, Expr)], fields: &[FieldDef], subst: &Subst) {
        for (name, value) in values {
            let field = fields.iter().find(|f| f.name == *name);
            let ty = field.map(|f| subst_type_expr(&f.ty, subst));
            let known = match field {
                Some(f) if ty.as_ref() == Some(&f.ty) => Known::ToProof,
                _ => Known::ToRunOnly,
            };
            self.place(value, ty.as_ref(), known);
        }
    }

    fn struct_lit(
        &mut self,
        name: &mut String,
        values: &mut [(String, Expr)],
        expected: Option<&TypeExpr>,
    ) -> Option<TypeExpr> {
        let decls = self.decls;
        let Some((type_params, fields)) = decls.structs.get(base_name(name)) else {
            self.fields(values, &[], &Subst::new());
            return Some(TypeExpr::Named(name.clone()));
        };
        if let Some((_, args)) = parse_generic_inst_str(name) {
            let subst = type_params.iter().cloned().zip(args).collect();
            self.fields(values, fields, &subst);
            return Some(TypeExpr::Named(name.clone()));
        }
        if type_params.is_empty() {
            self.fields(values, fields, &Subst::new());
            return Some(TypeExpr::Named(name.clone()));
        }
        // A tuple does not write its type arguments.
        let subst = self.fresh_args(type_params);
        let args = type_params.iter().map(|tp| subst[tp].display());
        let full = format!("{name}<{}>", args.collect::<Vec<_>>().join(","));
        let ty = TypeExpr::Named(full.clone());
        if let Some(expected) = expected {
            let expected = self.decls.types.resolve(&self.known(expected)).clone();
            self.unify(&ty, &expected);
        }
        let is_tuple = matches!(name.as_str(), "Tuple2" | "Tuple3" | "Tuple4");
        let has_shorthand = values.iter().any(|(_, e)| Self::is_shorthand_value(e));
        self.fields(values, fields, &subst);
        if is_tuple && has_shorthand {
            // Without them, the element could only hold this variant.
            *name = full;
        }
        Some(ty)
    }

    /// The type of a call of `sig` with `args`.
    fn call_of(&mut self, sig: &Signature, outer: &Subst, args: &mut [CallArg]) -> TypeExpr {
        let mut subst = self.fresh_args(&sig.type_params);
        subst.extend(outer.clone());
        let params = sig.params.iter().map(|ty| subst_type_expr(ty, &subst));
        let params: Vec<_> = params.collect();
        self.args(args, &params, Callee::Function(&sig.params));
        subst_type_expr(&sig.ret, &subst)
    }

    fn call(
        &mut self,
        callee: &str,
        args: &mut [CallArg],
        expected: Option<&TypeExpr>,
        span: Span,
    ) -> Option<TypeExpr> {
        let decls = self.decls;
        let mut kind = Callee::Reader;
        let params = match (self.in_scope(callee), callee) {
            (_, "assert") => vec![TypeExpr::Bool],
            (_, "assert_eq") => vec![self.fresh(); 2],
            (_, "secret" | "taint") => {
                let place = expected.map(|ty| self.known(ty));
                match place {
                    Some(TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner)) => vec![*inner],
                    _ => Vec::new(),
                }
            }
            (var, _) => match (var, decls.fns.get(callee), decls.types.extern_fn(callee)) {
                (Some(Some(ty)), ..) if closure_sig(&ty).is_some() => {
                    kind = Callee::Value;
                    // The checker only guesses the parameters of a closure in a variable.
                    ty.fn_signature().map_or(Vec::new(), |(params, _)| params)
                }
                (Some(ty), ..) if ty.as_ref().is_none_or(|ty| as_var(ty).is_some()) => Vec::new(),
                (_, Some(sig), _) => return Some(self.call_of(sig, &Subst::new(), args)),
                (_, None, Some(f)) => {
                    kind = Callee::Extern;
                    f.params.iter().map(|p| p.ty.clone()).collect()
                }
                _ => Vec::new(),
            },
        };
        let of = self.args(args, &params, kind);
        let shape = Expr::Call {
            callee: callee.into(),
            args: operand_args(0, of.len()),
            span,
        };
        self.type_of(&shape, &of)
    }

    /// `Type.method(args)`, `Effect.op(args)` or a function of a built-in module.
    fn static_call(
        &mut self,
        receiver: &str,
        method: &str,
        args: &mut [CallArg],
        span: Span,
    ) -> Option<TypeExpr> {
        let owner = TypeExpr::Named(receiver.into());
        if let Some(ty) = self.declared_method(&owner, method, args) {
            return Some(ty);
        }
        let params: Vec<_> = match self.decls.types.effect_op(receiver, method) {
            Some(op) => op.params.iter().map(|p| p.ty.clone()).collect(),
            // `check_row` has the conditions of the columns.
            None if self.refinements.is_some() => Vec::new(),
            None => match (
                self.decls.tables.get(receiver),
                lookup(receiver, method, true),
            ) {
                (Some(columns), _) if method == "insert" => {
                    columns.iter().map(|column| column.ty.clone()).collect()
                }
                (_, Some(op)) => (0..args.len()).map_while(|nth| op.param_ty(nth)).collect(),
                _ => Vec::new(),
            },
        };
        let of = self.args(args, &params, Callee::Value);
        if method == "insert" {
            self.check_row(receiver, args, &of);
        }
        if (receiver, method) == ("Str", "find_byte_opt") {
            return Some(TypeExpr::Named("Option<u64>".into()));
        }
        let shape = Expr::MethodCall {
            receiver: receiver.into(),
            method: method.into(),
            args: operand_args(0, of.len()),
            span,
        };
        self.type_of(&shape, &of)
    }

    /// The type of a call of a method that an `impl` for `owner` has.
    fn declared_method(
        &mut self,
        owner: &TypeExpr,
        method: &str,
        args: &mut [CallArg],
    ) -> Option<TypeExpr> {
        let decls = self.decls;
        let TypeExpr::Named(name) = owner else {
            return None;
        };
        let methods = decls
            .methods
            .get(&(base_name(name).into(), method.into()))?;
        let is_generic = |m: &&Method| !m.type_params.is_empty();
        let found = methods
            .iter()
            .find(|m| m.target.display() == *name)
            .or_else(|| methods.iter().find(is_generic))?;
        let mut subst = self.fresh_args(&found.type_params);
        self.unify(&subst_type_expr(&found.target, &subst), owner);
        subst.insert("Self".into(), owner.clone());
        Some(self.call_of(&found.sig, &subst, args))
    }

    /// The type of a call of `method` on a value of type `receiver`.
    fn method_call(
        &mut self,
        receiver: Option<TypeExpr>,
        method: &str,
        args: &mut [CallArg],
        expected: Option<&TypeExpr>,
        span: Span,
    ) -> Option<TypeExpr> {
        let owner = receiver.map(|ty| {
            let (ty, _) = self.follow(&ty);
            self.decls.place_ty(self.decls.types.resolve(&ty))
        });
        let mut params = Vec::new();
        if let Some(owner) = &owner {
            if let Some(ty) = self.declared_method(owner, method, args) {
                return Some(ty);
            }
            let (takes, ret) = self.built_in_method(owner, method);
            if ret.is_some() {
                self.args(args, &takes, Callee::of_built_in(Some(owner), method));
                return ret;
            }
            params = takes;
        }
        if let ("fold", [init, step]) = (method, &mut *args) {
            // The first value of the accumulator decides its type, and the result is the last one.
            let init_ty = self.expr(&mut init.expr, expected);
            let init_ty = init_ty.map(|ty| self.bare(ty));
            let elem = owner.as_ref().and_then(|ty| self.elem_ty(&self.known(ty)));
            let sig = match (&init_ty, elem) {
                (Some(acc), Some(elem)) => Some(fn_type(&[acc.clone(), elem], acc)),
                _ => None,
            };
            self.expr(&mut step.expr, sig.as_ref());
            return init_ty;
        }
        let callee = Callee::of_built_in(owner.as_ref(), method);
        let mut of = self.args(args, &params, callee);
        let shape = Expr::MethodCallExpr {
            receiver: Box::new(operand(of.len())),
            method: method.into(),
            args: operand_args(0, of.len()),
            span,
        };
        let taken = (owner.as_ref()).and_then(|owner| self.taken_elements(owner, method));
        of.push(owner);
        taken.or_else(|| self.type_of(&shape, &of))
    }

    /// The parameters of a method that the language gives to a value of type `owner`, as far as
    /// they matter here, and the type of a call that only `generic_fns` knows otherwise.
    fn built_in_method(
        &mut self,
        owner: &TypeExpr,
        method: &str,
    ) -> (Vec<TypeExpr>, Option<TypeExpr>) {
        let function =
            |from: &TypeExpr, to: &TypeExpr| vec![fn_type(std::slice::from_ref(from), to)];
        let option = |ty: &TypeExpr| Some(TypeExpr::Named(format!("Option<{}>", ty.display())));
        let result = |ok: &TypeExpr, err: &TypeExpr| {
            TypeExpr::Named(format!("Result<{},{}>", ok.display(), err.display()))
        };
        match (self.classify(owner), method) {
            (Some(TryKind::Option { ok_ty, .. }), "map") => {
                let to = self.fresh();
                return (function(&ok_ty, &to), option(&to));
            }
            (Some(TryKind::Option { ok_ty, .. }), "and_then") => {
                let to = option(&self.fresh());
                return (function(&ok_ty, to.as_ref().unwrap()), to);
            }
            (Some(TryKind::Result { ok_ty, err_ty, .. }), "map") => {
                let to = self.fresh();
                return (function(&ok_ty, &to), Some(result(&to, &err_ty)));
            }
            (Some(TryKind::Result { ok_ty, err_ty, .. }), "and_then") => {
                let to = result(&self.fresh(), &err_ty);
                return (function(&ok_ty, &to), Some(to));
            }
            (Some(TryKind::Result { ok_ty, err_ty, .. }), "map_err") => {
                let to = self.fresh();
                return (function(&err_ty, &to), Some(result(&ok_ty, &to)));
            }
            _ => {}
        }
        let owner = self.known(owner);
        let TypeExpr::Named(name) = &owner else {
            return (Vec::new(), None);
        };
        if let Some((key, value)) = parse_map_kv_tys(name) {
            return match method {
                "$get" => (vec![key], option(&value)),
                "set" | "get_or" => (vec![key, value], None),
                _ => (vec![key], None),
            };
        }
        if let Some(elem) = parse_channel_elem_ty(name).filter(|_| method == "send") {
            return (vec![elem], None);
        }
        let Some(elem) = self.elem_ty(&owner) else {
            return (Vec::new(), None);
        };
        if let Some(nth) = vec_elem_arg(method) {
            let mut params = vec![TypeExpr::U64; nth];
            params.push(elem);
            return (params, None);
        }
        match method {
            "$get" => (vec![TypeExpr::U64], option(&elem)),
            "$pop" => (Vec::new(), option(&elem)),
            "$find" => (function(&elem, &TypeExpr::Bool), option(&elem)),
            "filter" | "any" | "all" => (function(&elem, &TypeExpr::Bool), None),
            "map" => (function(&elem, &self.fresh()), None),
            _ => (Vec::new(), None),
        }
    }

    // Patterns.

    fn tuple_elems(&self, tuple: &TypeExpr) -> Vec<TypeExpr> {
        let (tuple, _) = self.follow(tuple);
        let elems = match self.decls.types.resolve(&tuple) {
            TypeExpr::Named(name) => parse_generic_inst_str(name),
            _ => None,
        };
        elems.map_or(Vec::new(), |(_, elems)| elems)
    }

    /// Lets patterns such as `Option<u64>.None` decide what is open in the type `matched` of the
    /// value that they match. Patterns that do not agree decide nothing.
    fn match_owners(&mut self, arms: &[MatchArm], matched: &TypeExpr) {
        let mut owners = BTreeMap::new();
        for arm in arms {
            self.owners(&arm.pattern, matched, &mut owners);
        }
        for (matched, owners) in owners {
            if let [owner] = &owners.into_iter().collect::<Vec<_>>()[..] {
                self.unify(&TypeExpr::parse(&matched), &TypeExpr::Named(owner.clone()));
            }
        }
    }

    /// Adds the enums that `pattern` names, by the type of the value that each of them matches.
    fn owners(
        &self,
        pattern: &Pattern,
        matched: &TypeExpr,
        out: &mut BTreeMap<String, BTreeSet<String>>,
    ) {
        match pattern {
            Pattern::Variant { typestate, .. } if pattern_enum(typestate).is_none() => {
                let owner = TypeExpr::parse(typestate);
                let owner = self.decls.place_ty(self.decls.types.resolve(&owner));
                let name = owner.display();
                let def = self.decls.enums.get(base_name(&name));
                let args = parse_generic_inst_str(&name).map_or(0, |(_, args)| args.len());
                if def.is_some_and(|def| !def.is_linear && def.type_params.len() == args) {
                    out.entry(matched.display()).or_default().insert(name);
                }
            }
            Pattern::Tuple(patterns) => {
                for (pattern, matched) in patterns.iter().zip(self.tuple_elems(matched)) {
                    self.owners(pattern, &matched, out);
                }
            }
            Pattern::Or(patterns) => {
                patterns.iter().for_each(|p| self.owners(p, matched, out));
            }
            _ => {}
        }
    }

    /// Replaces the shorthands in `arm` of a `match` on a value of type `matched`.
    fn arm(
        &mut self,
        arm: &mut MatchArm,
        matched: Option<&TypeExpr>,
        place: &TypeExpr,
    ) -> Option<TypeExpr> {
        let outer = self.env.len();
        let mut payloads = Vec::new();
        self.pattern(&mut arm.pattern, matched, arm.span, &mut payloads);
        if let Some(guard) = &mut arm.guard {
            self.expr(guard, Some(&TypeExpr::Bool));
        }
        let ty = self.expr(&mut arm.body, Some(place));
        self.env.truncate(outer);
        for payload in &mut payloads {
            let ty = self.follow(&payload.ty).0;
            payload.hides_fn = hides_fn(&Some(Some(ty).filter(|ty| as_var(ty).is_none())));
            if let Some(guard) = &mut arm.guard {
                payload.expr(guard);
            }
            payload.expr(&mut arm.body);
        }
        ty
    }

    fn pattern(
        &mut self,
        pattern: &mut Pattern,
        matched: Option<&TypeExpr>,
        span: Span,
        payloads: &mut Vec<Payload>,
    ) {
        match pattern {
            Pattern::Variant {
                typestate,
                variant,
                bind,
                payload: project,
            } if pattern_enum(typestate).is_some() => {
                let place = matched.map(|ty| self.follow(ty).0);
                let found = self.shorthand_ty(variant, place.as_ref(), None, true, span);
                let Some((ty, kind)) = found else {
                    *pattern = Pattern::Wildcard;
                    return;
                };
                if let Some(matched) = matched {
                    self.unify(matched, &ty);
                }
                self.open.push(Open {
                    name: variant.clone(),
                    ty,
                    span,
                    is_pattern: true,
                });
                if let (Some(name), Some((field, payload))) = (bind, payload(&kind, variant)) {
                    self.bind(name, Some(payload.clone()));
                    payloads.push(Payload {
                        name: name.clone(),
                        field: field.into(),
                        ty: payload.clone(),
                        hides_fn: false,
                    });
                }
                *typestate = enum_name(&kind).into();
                *project = false;
            }
            Pattern::Variant {
                typestate,
                variant,
                bind: Some(name),
                payload: project,
            } => {
                if std::mem::take(project) {
                    let owner = TypeExpr::parse(typestate);
                    if let Some(kind) = self.classify(&owner)
                        && let Some((field, ty)) = payload(&kind, variant)
                    {
                        self.bind(name, Some(ty.clone()));
                        payloads.push(Payload {
                            name: name.clone(),
                            field: field.into(),
                            ty: ty.clone(),
                            hides_fn: false,
                        });
                        return;
                    }
                    self.error(
                        "PATTERN_BINDING",
                        span,
                        format!("cannot extract a payload from {typestate}.{variant}"),
                        format!("use {typestate}.{variant} as {name} for the whole variant"),
                    );
                }
                let ty = TypeExpr::Typestate(typestate.clone(), variant.clone());
                self.bind(name, Some(ty));
            }
            Pattern::Bind(name) => self.bind(name, matched.cloned()),
            Pattern::Tuple(patterns) => {
                let elems = matched.map_or(Vec::new(), |ty| self.tuple_elems(ty));
                for (nth, pattern) in patterns.iter_mut().enumerate() {
                    self.pattern(pattern, elems.get(nth), span, payloads);
                }
            }
            Pattern::Or(patterns) => {
                let outer = payloads.len();
                for pattern in patterns {
                    self.pattern(pattern, matched, span, payloads);
                }
                if let Some(payload) = payloads.get(outer) {
                    let message = format!(
                        "`{}` names a value that not every alternative of `|` has",
                        payload.name
                    );
                    let suggestion = "write one arm for each alternative, or `_` for the value";
                    self.error("PATTERN_BINDING", span, message, suggestion.into());
                    payloads.truncate(outer + 1);
                }
            }
            Pattern::Variant { bind: None, .. }
            | Pattern::Wildcard
            | Pattern::Int(_)
            | Pattern::Range { .. }
            | Pattern::Bool(_)
            | Pattern::Str(_) => {}
        }
    }

    // The last step: the types that are known now go into the values and patterns.

    fn write_types(&self, b: &mut Block) {
        each_expr(b, &mut |e| self.write_types_in(e));
    }

    fn write_types_in(&self, e: &mut Expr) {
        match e {
            Expr::VariantLit {
                typestate: name, ..
            }
            | Expr::StructLit { name, .. } => self.write_type(name),
            Expr::Match { arms, .. } => {
                for arm in arms {
                    each_enum(&mut arm.pattern, &mut |name| self.write_type(name));
                }
            }
            _ => {}
        }
        each_part(e, &mut |part| match part {
            Part::Expr(e) => self.write_types_in(e),
            Part::Block(b) => self.write_types(b),
        });
    }

    fn write_type(&self, name: &mut String) {
        if name.contains('?') {
            let ty = self.known(&TypeExpr::Named(std::mem::take(name)));
            // Only a tuple can still be open here, by an element of unknown type.
            let open = open_vars(&ty).into_iter();
            let open = open.map(|id| (format!("?{id}"), TypeExpr::U64)).collect();
            *name = subst_type_expr(&ty, &open).display();
        }
    }
}

fn enum_name(kind: &TryKind) -> &str {
    let (TryKind::Option { enum_name, .. } | TryKind::Result { enum_name, .. }) = kind;
    enum_name
}

/// The `enum_of` of the variants of `kind`.
fn kind_enum(kind: &TryKind) -> &'static str {
    match kind {
        TryKind::Option { .. } => "Option",
        TryKind::Result { .. } => "Result",
    }
}

/// The field of the variant `name`, and its type. `None` has no field.
fn payload<'k>(kind: &'k TryKind, name: &str) -> Option<(&'k str, &'k TypeExpr)> {
    match (kind, name) {
        (
            TryKind::Option {
                ok_ty, some_field, ..
            },
            "Some",
        ) => Some((some_field, ok_ty)),
        (
            TryKind::Result {
                ok_ty, ok_field, ..
            },
            "Ok",
        ) => Some((ok_field, ok_ty)),
        (
            TryKind::Result {
                err_ty, err_field, ..
            },
            "Err",
        ) => Some((err_field, err_ty)),
        _ => None,
    }
}

/// Makes `name`, which `Some(name)` binds to the value in the variant, `name.field`: the full
/// pattern binds the variant. A `let name = variant.field` around the arm would not do, because a
/// second owner of a `Vec` in the variant is an error.
struct Payload {
    name: String,
    field: String,
    ty: TypeExpr,
    /// Whether `name()` calls the value, and not a function of that name.
    hides_fn: bool,
}

impl Payload {
    fn read(&self, span: Span) -> Box<Expr> {
        Box::new(Expr::FieldAccess {
            expr: Box::new(Expr::Var(self.name.clone(), span)),
            field: self.field.clone(),
            span,
        })
    }

    fn is_bound_by(&self, pattern: &Pattern) -> bool {
        match pattern {
            Pattern::Bind(name)
            | Pattern::Variant {
                bind: Some(name), ..
            } => *name == self.name,
            Pattern::Tuple(patterns) | Pattern::Or(patterns) => {
                patterns.iter().any(|p| self.is_bound_by(p))
            }
            _ => false,
        }
    }

    fn expr(&self, e: &mut Expr) {
        let span = e.span();
        match e {
            Expr::Var(name, _) if *name == self.name => {
                *e = *self.read(span);
                return;
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } if *receiver == self.name => {
                *e = Expr::MethodCallExpr {
                    receiver: self.read(span),
                    method: std::mem::take(method),
                    args: std::mem::take(args),
                    span,
                };
                if let Expr::MethodCallExpr { args, .. } = e {
                    args.iter_mut().for_each(|arg| self.expr(&mut arg.expr));
                }
                return;
            }
            // Only a name can be before `(`, so this is `match name.field { $name => $name(args) }`.
            // `name` again would not do: a function `name` wins over a closure that hides a
            // variable which is not one.
            Expr::Call { callee, args, .. } if self.hides_fn && *callee == self.name => {
                args.iter_mut().for_each(|arg| self.expr(&mut arg.expr));
                callee.insert(0, '$');
                let pattern = Pattern::Bind(callee.clone());
                let call = std::mem::replace(e, Expr::UnitLit(span));
                *e = Expr::Match {
                    scrutinee: self.read(span),
                    arms: vec![MatchArm {
                        pattern,
                        guard: None,
                        body: call,
                        span,
                    }],
                    span,
                };
                return;
            }
            // Only a variable can be before `[`.
            Expr::TableIndex { table, key, .. } if *table == self.name => {
                self.expr(key);
                let key = std::mem::replace(&mut **key, Expr::UnitLit(span));
                *e = Expr::MethodCallExpr {
                    receiver: self.read(span),
                    method: "get".into(),
                    args: vec![CallArg::read(key)],
                    span,
                };
                return;
            }
            Expr::Closure { params, .. } if params.contains(&self.name) => return,
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee);
                for arm in arms
                    .iter_mut()
                    .filter(|arm| !self.is_bound_by(&arm.pattern))
                {
                    arm.guard.iter_mut().for_each(|guard| self.expr(guard));
                    self.expr(&mut arm.body);
                }
                return;
            }
            Expr::Handle { body, arms, .. } => {
                self.expr(body);
                for arm in arms.iter_mut().filter(|a| !a.params.contains(&self.name)) {
                    self.expr(&mut arm.body);
                }
                return;
            }
            _ => {}
        }
        each_part(e, &mut |part| match part {
            Part::Expr(e) => self.expr(e),
            Part::Block(b) => self.block(b),
        });
    }

    fn block(&self, b: &mut Block) {
        for stmt in &mut b.stmts {
            let hides_in_body = matches!(stmt,
                Stmt::ForRange { var, .. } | Stmt::ParFor { var, .. } | Stmt::ForIn { var, .. }
                    if *var == self.name);
            each_stmt_part(stmt, &mut |part| match part {
                Part::Expr(e) => self.expr(e),
                Part::Block(_) if hides_in_body => {}
                Part::Block(b) => self.block(b),
            });
            if matches!(stmt, Stmt::Let { name, .. } if *name == self.name) {
                return;
            }
        }
        if let Some(tail) = &mut b.tail {
            self.expr(tail);
        }
    }
}

// Walking.

pub(crate) enum Part<'e> {
    Expr(&'e mut Expr),
    Block(&'e mut Block),
}

pub(crate) fn each_stmt_part(stmt: &mut Stmt, f: &mut dyn FnMut(Part<'_>)) {
    match stmt {
        Stmt::Let { value, .. } | Stmt::ExprStmt { expr: value, .. } => f(Part::Expr(value)),
        Stmt::Assign { target, value, .. } => {
            if let LValue::TableField { key, .. } | LValue::Index { index: key, .. } = target {
                f(Part::Expr(key));
            }
            f(Part::Expr(value));
        }
        Stmt::Return { value, .. } | Stmt::Fail { message: value, .. } => {
            value.iter_mut().for_each(|e| f(Part::Expr(e)));
        }
        Stmt::If {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            f(Part::Expr(cond));
            f(Part::Block(then_blk));
            else_blk.iter_mut().for_each(|b| f(Part::Block(b)));
        }
        Stmt::While {
            cond,
            invariants,
            decreases,
            body,
            ..
        } => {
            f(Part::Expr(cond));
            let conditions = invariants.iter_mut().chain(decreases);
            conditions.for_each(|e| f(Part::Expr(e)));
            f(Part::Block(body));
        }
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParFor {
            start, end, body, ..
        } => {
            f(Part::Expr(start));
            f(Part::Expr(end));
            f(Part::Block(body));
        }
        Stmt::ForIn { iter, body, .. } => {
            f(Part::Expr(iter));
            f(Part::Block(body));
        }
        Stmt::Parallel { body, .. } | Stmt::Spawn { body, .. } | Stmt::Arena { body, .. } => {
            f(Part::Block(body));
        }
        Stmt::Break(_) | Stmt::Continue(_) => {}
    }
}

pub(crate) fn each_part(e: &mut Expr, f: &mut dyn FnMut(Part<'_>)) {
    match e {
        Expr::IntLit(..)
        | Expr::FloatLit(..)
        | Expr::BoolLit(..)
        | Expr::StrLit(..)
        | Expr::UnitLit(_)
        | Expr::Var(..)
        | Expr::Hole { .. } => {}
        Expr::Old(expr, _)
        | Expr::Unary { expr, .. }
        | Expr::FieldAccess { expr, .. }
        | Expr::TableIndex { key: expr, .. }
        | Expr::Declassify { expr, .. }
        | Expr::Sanitize { expr, .. }
        | Expr::Closure { body: expr, .. }
        | Expr::Comptime { expr, .. }
        | Expr::Try { expr, .. } => f(Part::Expr(expr)),
        Expr::Binary { lhs, rhs, .. } => {
            f(Part::Expr(lhs));
            f(Part::Expr(rhs));
        }
        Expr::StructLit { fields, .. } | Expr::VariantLit { fields, .. } => {
            fields.iter_mut().for_each(|(_, e)| f(Part::Expr(e)));
        }
        Expr::Call { args, .. } | Expr::MethodCall { args, .. } => {
            args.iter_mut().for_each(|arg| f(Part::Expr(&mut arg.expr)));
        }
        Expr::MethodCallExpr { receiver, args, .. } => {
            f(Part::Expr(receiver));
            args.iter_mut().for_each(|arg| f(Part::Expr(&mut arg.expr)));
        }
        Expr::TierRpc { body, .. } => f(Part::Block(body)),
        Expr::Match {
            scrutinee, arms, ..
        } => {
            f(Part::Expr(scrutinee));
            for arm in arms {
                arm.guard.iter_mut().for_each(|e| f(Part::Expr(e)));
                f(Part::Expr(&mut arm.body));
            }
        }
        Expr::IfExpr {
            cond,
            then_blk,
            else_blk,
            ..
        } => {
            f(Part::Expr(cond));
            f(Part::Block(then_blk));
            f(Part::Block(else_blk));
        }
        Expr::Handle { body, arms, .. } => {
            f(Part::Expr(body));
            arms.iter_mut().for_each(|arm| f(Part::Expr(&mut arm.body)));
        }
        Expr::FormatStr { parts, .. } => {
            for part in parts {
                if let FormatPart::Expr(e) = part {
                    f(Part::Expr(e));
                }
            }
        }
        Expr::VecLit { elems, .. } => elems.iter_mut().for_each(|e| f(Part::Expr(e))),
    }
}

/// Calls `f` for the expressions in the statements of `b`, but not for the parts of them.
pub(crate) fn each_expr(b: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
    for stmt in &mut b.stmts {
        each_stmt_part(stmt, &mut |part| match part {
            Part::Expr(e) => f(e),
            Part::Block(b) => each_expr(b, f),
        });
    }
    if let Some(tail) = &mut b.tail {
        f(tail);
    }
}

pub(crate) fn is_vec_new(e: &Expr) -> bool {
    matches!(e, Expr::MethodCall { receiver, method, args, .. }
        if receiver == "Vec" && method == "new" && args.is_empty())
}

pub(crate) fn is_empty_vec(e: &Expr) -> bool {
    is_vec_new(e) || matches!(e, Expr::VecLit { elems, ty: None, .. } if elems.is_empty())
}

/// Why a calculation has no value as an `i64`.
pub(crate) enum NoValue<'e> {
    /// The value of this literal or step, the first such one, is not an `i64`.
    Outside(&'e Expr, i128),
    /// It is not a calculation that only has literals, or it always stops the program.
    Unknown,
}

/// The value of a calculation that only has literals, in a place for an `i64`.
pub(crate) fn signed_value(e: &Expr) -> Result<i128, NoValue<'_>> {
    let wrap = |value: i128| i128::from(value as i64);
    let value = match e {
        Expr::IntLit(value, _) => *value,
        Expr::Comptime { expr, .. } => return signed_value(expr),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
            ..
        } => match expr.as_ref() {
            Expr::IntLit(magnitude, _) => -magnitude,
            expr => -signed_value(expr)?,
        },
        Expr::Binary { op, lhs, rhs, .. } => {
            // In `x - 1 - 1` this is the short side.
            let rhs = match op {
                BinOp::Shl | BinOp::Shr => literal_count(rhs)
                    .filter(|count| (0..64).contains(count))
                    .ok_or(NoValue::Unknown),
                _ => signed_value(rhs),
            };
            if matches!(rhs, Err(NoValue::Unknown)) {
                return rhs;
            }
            let (lhs, rhs) = (signed_value(lhs)?, rhs?);
            match op {
                BinOp::Add => lhs + rhs,
                BinOp::Sub => lhs - rhs,
                BinOp::Mul => lhs * rhs,
                BinOp::WrapAdd => wrap(lhs + rhs),
                BinOp::WrapSub => wrap(lhs - rhs),
                BinOp::WrapMul => wrap(lhs * rhs),
                BinOp::Div | BinOp::Mod if rhs == 0 => return Err(NoValue::Unknown),
                // The remainder stops where the quotient does.
                BinOp::Mod if rhs != -1 => lhs % rhs,
                BinOp::Mod if lhs != i64::MIN.into() => 0,
                BinOp::Div | BinOp::Mod => lhs / rhs,
                BinOp::BitAnd => lhs & rhs,
                BinOp::BitOr => lhs | rhs,
                BinOp::BitXor => lhs ^ rhs,
                BinOp::Shl => wrap(lhs << rhs),
                BinOp::Shr => lhs >> rhs,
                _ => return Err(NoValue::Unknown),
            }
        }
        _ => return Err(NoValue::Unknown),
    };
    match i64::try_from(value) {
        Ok(_) => Ok(value),
        Err(_) => Err(NoValue::Outside(e, value)),
    }
}

/// The value of the count of a shift that only has literals, if an `i64` or a `u64` holds each step
/// of it.
pub(crate) fn literal_count(e: &Expr) -> Option<i128> {
    let value = match e {
        Expr::IntLit(value, _) => *value,
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
            ..
        } => -literal_count(expr)?,
        Expr::Binary { op, lhs, rhs, .. } => {
            let rhs = literal_count(rhs)?;
            let lhs = literal_count(lhs)?;
            match op {
                BinOp::Add => lhs + rhs,
                BinOp::Sub => lhs - rhs,
                BinOp::Mul => lhs.checked_mul(rhs)?,
                BinOp::Div => lhs.checked_div(rhs)?,
                BinOp::Mod => lhs.checked_rem(rhs)?,
                BinOp::BitAnd => lhs & rhs,
                BinOp::BitOr => lhs | rhs,
                BinOp::BitXor => lhs ^ rhs,
                BinOp::Shl if lhs >= 0 && (0..64).contains(&rhs) => ((lhs as u64) << rhs).into(),
                BinOp::Shr if (0..64).contains(&rhs) => lhs >> rhs,
                _ => return None,
            }
        }
        _ => return None,
    };
    (i64::try_from(value).is_ok() || u64::try_from(value).is_ok()).then_some(value)
}

/// The value of a calculation such as `0 - 7` or `1 << 63`, which is another number as a `u64`.
fn below_zero(e: &Expr) -> Option<i128> {
    let value = match e {
        Expr::Binary { .. } => signed_value(e).ok()?,
        _ => return None,
    };
    (value < 0).then_some(value)
}

pub(crate) fn is_below_zero(e: &Expr) -> bool {
    below_zero(e).is_some()
}

/// Calculates the literals in `e`, whose value is an `i64`, as signed. A variable keeps its type.
fn make_signed(e: &mut Expr) {
    if let Some(value) = below_zero(e) {
        *e = Expr::IntLit(value, e.span());
        return;
    }
    let in_tail = |b: &mut Block| b.tail.iter_mut().for_each(|tail| make_signed(tail));
    match e {
        Expr::Unary { expr, .. }
        | Expr::Old(expr, _)
        | Expr::Comptime { expr, .. }
        | Expr::Handle { body: expr, .. } => make_signed(expr),
        Expr::Binary { op, lhs, rhs, .. } => {
            make_signed(lhs);
            // The count of a shift has no sign.
            if !matches!(op, BinOp::Shl | BinOp::Shr) {
                make_signed(rhs);
            }
        }
        Expr::IfExpr {
            then_blk, else_blk, ..
        } => {
            in_tail(then_blk);
            in_tail(else_blk);
        }
        Expr::Match { arms, .. } => arms.iter_mut().for_each(|arm| make_signed(&mut arm.body)),
        Expr::TierRpc { body, .. } => in_tail(body),
        _ => {}
    }
}

fn block_has_shorthand(b: &mut Block) -> bool {
    let mut found = false;
    each_expr(b, &mut |e| found = found || has_shorthand(e));
    found || has_field_element(b)
}

fn has_field_element(b: &mut Block) -> bool {
    b.stmts.iter_mut().any(|stmt| {
        let mut found =
            matches!(stmt, Stmt::Assign { target, .. } if indexed_field(target).is_some());
        each_stmt_part(stmt, &mut |part| {
            if let Part::Block(b) = part {
                found = found || has_field_element(b);
            }
        });
        found
    })
}

/// The method of a vector or a map for `place[key]` and `place[key] = value`, as the parser writes
/// them if `place` is not a variable.
pub(crate) fn element_method(name: &str) -> Option<&'static str> {
    match name {
        "$index" => Some("get"),
        "$set" => Some("set"),
        _ => None,
    }
}

/// The name of the field in the target `variable.field[key]`.
pub(crate) fn indexed_field(target: &LValue) -> Option<&str> {
    match target {
        LValue::TableField { field, .. } => field.strip_prefix("$index"),
        _ => None,
    }
}

/// `variable.field[key] op value` as a call of `$set`. The key runs once and first, then `value`,
/// and then the read of the old element.
fn set_field_element(stmt: Stmt, out: &mut Vec<Stmt>) {
    let Stmt::Assign {
        target,
        op,
        mut value,
        span,
    } = stmt
    else {
        return out.push(stmt);
    };
    let Some(field) = indexed_field(&target).map(str::to_string) else {
        return out.push(Stmt::Assign {
            target,
            op,
            value,
            span,
        });
    };
    let LValue::TableField {
        table,
        mut key,
        span: site,
        ..
    } = target
    else {
        unreachable!()
    };
    // A place for `site_types`.
    let span = if site.line == 0 { site } else { span };
    let place = read_field(&table, &field, span);
    let element = |method: &str, args| Expr::MethodCallExpr {
        receiver: Box::new(place.clone()),
        method: method.into(),
        args,
        span,
    };
    if op != AssignOp::Assign {
        let value_first = !stable_operand(&value);
        for (name, e, first) in [
            (places::KEY, &mut *key, value_first),
            (places::BY, &mut value, value_first),
        ] {
            if !matches!(e, Expr::IntLit(..)) && (first || !stable_operand(e)) {
                let e = std::mem::replace(e, Expr::Var(name.into(), span));
                out.push(let_stmt(name, None, e, span));
            }
        }
        value = Expr::Binary {
            op: match op {
                AssignOp::SubAssign => BinOp::Sub,
                _ => BinOp::Add,
            },
            lhs: Box::new(element("$index", vec![CallArg::read((*key).clone())])),
            rhs: Box::new(value),
            span,
        };
    }
    let args = vec![CallArg::read(*key), CallArg::read(value)];
    out.push(Stmt::ExprStmt {
        expr: element("$set", args),
        span,
    });
}

fn has_shorthand(e: &mut Expr) -> bool {
    fn in_pattern(pattern: &Pattern) -> bool {
        match pattern {
            Pattern::Variant {
                typestate, payload, ..
            } => *payload || pattern_enum(typestate).is_some(),
            Pattern::Tuple(patterns) | Pattern::Or(patterns) => patterns.iter().any(in_pattern),
            _ => false,
        }
    }
    let mut found = match e {
        _ if is_empty_vec(e) || is_below_zero(e) || is_text_call(e) || is_demanding(e) => true,
        _ if outside_read(e).is_some() => true,
        Expr::Var(name, _)
        | Expr::Call { callee: name, .. }
        | Expr::MethodCall { receiver: name, .. }
            if enum_of(name).is_some() =>
        {
            true
        }
        Expr::MethodCall { method, .. } => option_read(method).is_some(),
        Expr::Match { arms, .. } => arms.iter().any(|arm| in_pattern(&arm.pattern)),
        Expr::MethodCallExpr { method, .. } => {
            element_method(method).is_some() || option_read(method).is_some()
        }
        _ => false,
    };
    if !found {
        each_part(e, &mut |part| {
            found = found
                || match part {
                    Part::Expr(e) => has_shorthand(e),
                    Part::Block(b) => block_has_shorthand(b),
                }
        });
    }
    found
}
