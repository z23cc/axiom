//! The condition of a type is checked where a value gets into a place of that type.
//!
//! `let p: Pct = e` with `type Pct = u64 where self <= 100` asserts `p <= 100`, and so does each
//! other place: a field, a variant, a column, an element, an argument, a result. The places are the
//! ones where the walk of the shorthands starts with a new expected type.

use super::*;
use crate::frontend::fmt::format_expr;
use crate::opt::contracts::{Refinements, assert_parts};

/// The name of the value in a condition.
pub(super) const VALUE: &str = "self";
/// The result of a call that also wrote to a place. A program cannot write this name.
const RESULT: &str = "$result";
/// The key and the value of an assignment like `T[key].c += value`.
pub(super) const KEY: &str = "$key";
pub(super) const BY: &str = "$by";

/// Whether `write_out` made this variable.
pub(crate) fn is_compound_part(name: &str) -> bool {
    matches!(name, KEY | BY)
}

/// Whether a proof has an obligation of its own for a place.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Known {
    /// The program declares the place with the type.
    ToProof,
    /// The type is an argument of the type of something else, as in `Vec<Pct>`, or the result of a
    /// closure or a handler.
    ToRunOnly,
}

/// Adds the checks to every function, method and test of `m`. For a proof, a check is a variable
/// of the type, and only the places that are `ToRunOnly` get one. The result is what no check at
/// run time can make right.
pub(crate) fn check_places(m: &mut Module, refinements: &Refinements) -> Vec<Diagnostic> {
    let decls = Decls::of(m);
    let pass = |symbol: &str, ret| {
        let mut pass = Desugar::new(&decls, symbol.into(), ret);
        pass.refinements = Some(refinements);
        pass
    };
    let check_fn = |f: &mut FnDef, this: Option<&ImplTarget>| {
        let mut subst = Subst::new();
        let mut type_params = f.type_params.clone();
        if let Some(this) = this {
            subst.insert("Self".into(), TypeExpr::Named(this.ty.clone()));
            type_params.extend(this.type_params.iter().cloned());
        }
        let ret = subst_type_expr(&f.ret_ty, &subst);
        let mut pass = pass(&f.name, Some(ret.clone()));
        pass.type_params = type_params;
        for p in &f.params {
            pass.declare(&p.name, Some(subst_type_expr(&p.ty, &subst)));
        }
        pass.body(&mut f.body, &ret);
        pass.diagnostics
    };
    let mut diagnostics = Vec::new();
    for item in &mut m.items {
        match item {
            Item::Fn(f) => diagnostics.extend(check_fn(f, None)),
            Item::Impl(im) => {
                let this = ImplTarget {
                    ty: im.target_ty.clone(),
                    type_params: im.type_params.clone(),
                };
                for f in &mut im.methods {
                    diagnostics.extend(check_fn(f, Some(&this)));
                }
            }
            Item::Test(t) => {
                let mut pass = pass(&t.name, None);
                pass.block(&mut t.body, None);
                diagnostics.extend(pass.diagnostics);
            }
            _ => {}
        }
    }
    diagnostics
}

struct ImplTarget {
    ty: String,
    type_params: Vec<String>,
}

fn block_expr(stmts: Vec<Stmt>, tail: Option<Expr>, span: Span) -> Expr {
    Expr::IfExpr {
        cond: Box::new(Expr::BoolLit(true, span)),
        then_blk: Block {
            stmts,
            tail: tail.map(Box::new),
            span,
        },
        else_blk: Block {
            stmts: Vec::new(),
            tail: None,
            span,
        },
        span,
    }
}

pub(super) fn let_stmt(name: &str, ty: Option<TypeExpr>, value: Expr, span: Span) -> Stmt {
    Stmt::Let {
        mutable: false,
        name: name.into(),
        ty,
        value,
        span,
    }
}

pub(super) fn read_field(of: &str, field: &str, span: Span) -> Expr {
    Expr::FieldAccess {
        expr: Box::new(Expr::Var(of.into(), span)),
        field: field.into(),
        span,
    }
}

/// The types that an extern function gets in fewer bits.
fn is_compact(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(name) if matches!(name.as_str(), "u8" | "u16" | "u32" | "i32" | "f32"))
}

/// A constant store into a narrow container need not turn an otherwise unchecked
/// function into a proof of every subsequent access. Use the declared bounds.
fn number(e: &Expr) -> Option<i128> {
    match e {
        Expr::IntLit(n, _) => Some(*n),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
            ..
        } => match **expr {
            Expr::IntLit(n, _) => n.checked_neg(),
            _ => None,
        },
        _ => None,
    }
}
/// Whether a `Vec` checks `e` before it stores it as an element of type `ty`.
fn check_store(ty: &TypeExpr, e: &Expr) -> bool {
    !is_packed(ty) || number(e).is_some()
}

fn within_bounds(e: &Expr, bounds: &[Expr], signed: bool) -> bool {
    fn holds(n: i128, bound: &Expr) -> bool {
        let Expr::Binary { op, lhs, rhs, .. } = bound else {
            return false;
        };
        if *op == BinOp::And {
            return holds(n, lhs) && holds(n, rhs);
        }
        if !matches!(&**lhs, Expr::Var(name, _) if name == VALUE) {
            return false;
        }
        match (op, number(rhs)) {
            (BinOp::Le, Some(max)) => n <= max,
            (BinOp::Ge, Some(min)) => n >= min,
            _ => false,
        }
    }
    number(e).is_some_and(|n| (n >= 0 || signed) && bounds.iter().all(|bound| holds(n, bound)))
}

/// A `Vec` keeps an element of these types in its own format, without a check. A `Map` and a
/// `Channel` keep words, so they check them like any other type.
fn is_packed(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(name) if matches!(name.as_str(), "u8" | "f32"))
}

fn is_vec(ty: &TypeExpr) -> bool {
    matches!(unlabelled(ty), TypeExpr::Named(name) if vec_elem_ty(&name).is_some())
}

/// What happens to the arguments of a call.
#[derive(Clone, Copy)]
pub(super) enum Callee<'a> {
    /// It checks the types that it declares for its parameters itself, but not a type inside of
    /// them, and not what the call puts in for a type parameter.
    Function(&'a [TypeExpr]),
    /// It is only known by the types of its parameters.
    Value,
    /// It checks the range of a compact type before the value is converted.
    Extern,
    /// It is a `Vec`, which keeps the arguments in its own format.
    Vec,
    /// It keeps the arguments as words.
    Container,
    GetOr,
    /// It is built in, and only looks at the arguments.
    Reader,
}

impl Callee<'_> {
    /// `method` of a value of the type `owner`.
    pub(super) fn of_built_in(owner: Option<&TypeExpr>, method: &str) -> Self {
        let is_vec = owner.is_some_and(is_vec);
        match method {
            "push" | "set" | "set_unchecked" if is_vec => Callee::Vec,
            "push" | "set" | "set_unchecked" | "send" => Callee::Container,
            "get_or" => Callee::GetOr,
            _ => Callee::Reader,
        }
    }
}

impl Desugar<'_> {
    /// Checks the statements and the result of a function that returns `ret`.
    fn body(&mut self, b: &mut Block, ret: &TypeExpr) {
        let params = self.env.len();
        self.stmts(&mut b.stmts);
        if let Some(tail) = &mut b.tail {
            self.place(tail, Some(ret), Known::ToProof);
        }
        self.env.truncate(params);
    }

    /// Visits `stmts`, and adds the checks of each one around it.
    pub(super) fn stmts(&mut self, stmts: &mut Vec<Stmt>) {
        // Only a first use as a direct push determines an empty vector's element type.
        // An earlier read, escape or assignment already fixed its type.
        let mut empty = BTreeMap::<String, (usize, usize)>::new();
        let mut written = Vec::with_capacity(stmts.len());
        for stmt in stmts.drain(..) {
            set_field_element(stmt, &mut written);
        }
        for mut stmt in written {
            if !empty.is_empty() {
                if let Stmt::ExprStmt {
                    expr:
                        Expr::MethodCall {
                            receiver,
                            method,
                            args,
                            ..
                        },
                    ..
                } = &stmt
                    && let Some((index, binding)) = empty.remove(receiver)
                    && method == "push"
                    && args.len() == 1
                {
                    // A direct first push can defer a generic argument to specialization.
                    // A later push (including one in a loop) cannot choose the layout.
                    let elem = self.type_of(&args[0].expr, &[]);
                    let inferred = match &elem {
                        Some(ty) if self.decls.types.is_i64(ty) => Some("Vec<i64>"),
                        Some(TypeExpr::Named(n)) if self.type_params.contains(n) => Some("Vec"),
                        _ => None,
                    };
                    if let Some(name) = inferred {
                        let ty = TypeExpr::Named(name.into());
                        if let Stmt::Let {
                            ty: declared,
                            value,
                            ..
                        } = &mut stmts[index]
                        {
                            self.note_elements(value.span(), elem.as_ref().expect("inferred"));
                            *declared = Some(ty.clone());
                        }
                        self.env[binding].1 = Some(ty);
                    }
                }
                if !empty.is_empty() {
                    let mut used = BTreeSet::new();
                    crate::opt::concurrent::collect_free_vars_stmt(
                        &stmt,
                        &mut BTreeSet::new(),
                        &mut used,
                    );
                    for name in used {
                        empty.remove(&name);
                    }
                }
            }
            if let Stmt::Let {
                name, ty, value, ..
            } = &stmt
            {
                empty.remove(name);
                if self.refinements.is_none() && ty.is_none() && is_empty_vec(value) {
                    empty.insert(name.clone(), (stmts.len(), self.env.len()));
                }
            }
            let start = self.open.len();
            self.stmt(&mut stmt);
            self.settle(start);
            stmts.append(&mut self.before);
            stmts.push(stmt);
            stmts.append(&mut self.after);
        }
    }

    /// `expr` for a value that gets into a place of type `ty`.
    pub(super) fn place(
        &mut self,
        e: &mut Expr,
        ty: Option<&TypeExpr>,
        known: Known,
    ) -> Option<TypeExpr> {
        let found = self.expr(e, ty);
        if let Some(ty) = ty {
            self.check_value(e, ty, found.as_ref(), known);
        }
        found
    }

    /// `place` for an element of a container.
    pub(super) fn element(&mut self, e: &mut Expr, ty: &TypeExpr) -> Option<TypeExpr> {
        if is_packed(ty) {
            return self.expr(e, Some(ty));
        }
        self.place(e, Some(ty), Known::ToRunOnly)
    }

    fn in_proof(&self) -> bool {
        self.refinements.is_some_and(|r| r.in_proof)
    }

    /// The type of a variable without an annotation, which has no condition.
    pub(super) fn bare(&self, ty: TypeExpr) -> TypeExpr {
        if self.refinements.is_none() {
            return ty;
        }
        match self.known(&ty) {
            TypeExpr::Secret(label, inner) => TypeExpr::Secret(label, Box::new(self.bare(*inner))),
            TypeExpr::Tainted(inner) => TypeExpr::Tainted(Box::new(self.bare(*inner))),
            ty if self.conditions(&ty, VALUE).is_empty() => ty,
            ty => self.decls.types.resolve(&ty).clone(),
        }
    }

    pub(super) fn conditions(&self, ty: &TypeExpr, name: &str) -> Vec<Expr> {
        self.refinements.map_or(Vec::new(), |refinements| {
            refinements.conditions(ty, name, |n| self.type_params.contains(n))
        })
    }

    /// Makes `e`, of type `found`, fault if its value is wrong for a place of type `ty`.
    pub(super) fn check_value(
        &mut self,
        e: &mut Expr,
        ty: &TypeExpr,
        found: Option<&TypeExpr>,
        known: Known,
    ) {
        self.check_elements(ty, found, e.span());
        let name = self.value_name(e);
        let checks = self.checks(e, ty, found, &name, known);
        self.with_checks(e, self.checked_ty(ty, found), name, checks);
    }

    /// The type that a value for a place of type `ty` is checked with. No engine can compare one
    /// that is in a union already.
    fn checked_ty<'t>(&self, ty: &'t TypeExpr, found: Option<&'t TypeExpr>) -> &'t TypeExpr {
        found.filter(|_| self.is_union(ty)).unwrap_or(ty)
    }

    fn is_union(&self, ty: &TypeExpr) -> bool {
        matches!(self.decls.types.resolve(ty), TypeExpr::Union(_))
    }

    /// Checks `value`, which the variable `name` of type `ty` gets.
    pub(super) fn check_variable(
        &mut self,
        name: &str,
        value: &mut Expr,
        ty: &TypeExpr,
        found: Option<&TypeExpr>,
    ) {
        if self.is_union(ty) {
            self.check_value(value, ty, found, Known::ToProof);
        } else {
            self.check_elements(ty, found, value.span());
            let mut checks = self.checks(value, ty, found, name, Known::ToProof);
            self.after.append(&mut checks);
        }
    }

    /// Checks what `e?` returns early, where `e` has the type `found`: a `None` or an `Err` that gets
    /// into the result type of the function.
    pub(super) fn check_early_return(&mut self, e: &mut Expr, found: Option<&TypeExpr>) {
        let (Some(_), Some(ret), Some(found)) = (self.refinements, self.ret.clone(), found) else {
            return;
        };
        let (Some(from), Some(to)) = (self.classify(found), self.classify(&ret)) else {
            return;
        };
        let variant = match &from {
            TryKind::Option { .. } => "None",
            TryKind::Result { .. } => "Err",
        };
        let parts = [&from, &to].map(|kind| payload(kind, variant));
        if parts[0] == parts[1] && self.conditions(&ret, VALUE).is_empty() {
            return;
        }
        let span = e.span();
        let bind = self.part_name(VALUE, variant);
        let fields = parts[0].zip(parts[1]).map(|((from, _), (to, _))| {
            let value = read_field(&bind, from, span);
            (to.to_string(), value)
        });
        let mut early = Expr::VariantLit {
            typestate: enum_name(&to).into(),
            variant: variant.into(),
            fields: fields.into_iter().collect(),
            span,
        };
        let outer = self.env.len();
        let bound = TypeExpr::Typestate(enum_name(&from).into(), variant.into());
        self.bind(&bind, Some(bound));
        self.place(&mut early, Some(&ret), Known::ToRunOnly);
        self.env.truncate(outer);
        let arm = |pattern, stmts| MatchArm {
            pattern,
            guard: None,
            body: block_expr(stmts, Some(Expr::UnitLit(span)), span),
            span,
        };
        let pattern = Pattern::Variant {
            typestate: enum_name(&from).into(),
            variant: variant.into(),
            bind: Some(bind),
            payload: false,
        };
        let name = self.value_name(e);
        let expr = Expr::Match {
            scrutinee: Box::new(Expr::Var(name.clone(), span)),
            arms: vec![
                arm(pattern, vec![let_stmt(RESULT, None, early, span)]),
                arm(Pattern::Wildcard, Vec::new()),
            ],
            span,
        };
        self.with_checks(e, found, name, vec![Stmt::ExprStmt { expr, span }]);
    }

    /// The variable `e`, or the variable that `with_checks` makes for its value.
    fn value_name(&self, e: &Expr) -> String {
        match e {
            Expr::Var(name, _) if self.in_scope(name).is_some() => name.clone(),
            // A report shows it.
            _ if self.in_proof() => format_expr(e),
            _ => VALUE.into(),
        }
    }

    fn with_checks(&self, e: &mut Expr, ty: &TypeExpr, name: String, mut checks: Vec<Stmt>) {
        if checks.is_empty() {
            return;
        }
        let span = e.span();
        let value = std::mem::replace(e, Expr::UnitLit(span));
        if !matches!(&value, Expr::Var(var, _) if *var == name) {
            let ty = (!self.in_proof()).then(|| self.known(ty));
            checks.insert(0, let_stmt(&name, ty, value, span));
        }
        *e = block_expr(checks, Some(Expr::Var(name, span)), span);
    }

    /// Asserts that the variable `name`, which has the value of `e`, is right for a place of type
    /// `ty`. `found` is the type of `e`.
    pub(super) fn checks(
        &self,
        e: &Expr,
        ty: &TypeExpr,
        found: Option<&TypeExpr>,
        name: &str,
        known: Known,
    ) -> Vec<Stmt> {
        let mut checks = Vec::new();
        if self.refinements.is_none() {
            return checks;
        }
        let ty = self.known(ty);
        let fits = known == Known::ToRunOnly
            && is_compact(&ty)
            && within_bounds(
                e,
                &self.conditions(&ty, VALUE),
                self.decls.types.resolve(&ty) == &TypeExpr::I64,
            );
        if !fits && !self.is_checked(e, &ty) {
            self.assert_conditions(&ty, name, known, &mut checks);
        }
        self.assert_parts_of(&ty, found, name, e.span(), &mut checks);
        checks
    }

    fn assert_conditions(&self, ty: &TypeExpr, name: &str, known: Known, checks: &mut Vec<Stmt>) {
        let conditions = self.conditions(ty, name);
        if !self.in_proof() {
            for condition in conditions {
                assert_parts(condition, checks);
            }
        } else if let (Some(first), Known::ToRunOnly) = (conditions.first(), known) {
            let span = first.span();
            let value = Expr::Var(name.into(), span);
            checks.push(let_stmt(name, Some(ty.clone()), value, span));
        }
    }

    /// Whether the program declares the place `e` with the type `ty`.
    fn is_declared(&self, e: &Expr, ty: &TypeExpr) -> bool {
        let (expr, field) = match e {
            Expr::Var(name, _) => return self.in_scope(name).flatten().as_ref() == Some(ty),
            Expr::FieldAccess { expr, field, .. } => (expr, field),
            _ => return false,
        };
        let owner = self.type_of(expr, &[]);
        let owner = owner.map(|ty| self.decls.place_ty(self.decls.types.resolve(&ty)));
        let field_ty = match &owner {
            Some(TypeExpr::Named(name)) if self.decls.structs.contains_key(name) => {
                self.decls.types.field(name, field)
            }
            Some(TypeExpr::Typestate(name, variant)) => {
                self.decls.types.variant_field(name, variant, field)
            }
            _ => None,
        };
        field_ty == Some(ty)
    }

    fn known_place(&self, e: &Expr, ty: &TypeExpr) -> Known {
        if self.is_declared(e, ty) {
            Known::ToProof
        } else {
            Known::ToRunOnly
        }
    }

    /// Whether the value of `e` passed the check of `ty` when it got into another place.
    fn is_checked(&self, e: &Expr, ty: &TypeExpr) -> bool {
        match e {
            Expr::Var(..) | Expr::FieldAccess { .. } => self.is_declared(e, ty),
            Expr::Call { callee, .. } if self.in_scope(callee).is_none() => {
                let sig = self.decls.fns.get(callee);
                sig.is_some_and(|sig| sig.type_params.is_empty() && sig.ret == *ty)
            }
            _ => false,
        }
    }

    /// Checks the values inside of `name` whose types are type arguments of `ty`. They were checked
    /// before if `found` has the same arguments.
    fn assert_parts_of(
        &self,
        ty: &TypeExpr,
        found: Option<&TypeExpr>,
        name: &str,
        span: Span,
        checks: &mut Vec<Stmt>,
    ) {
        let whole = |ty: &TypeExpr| {
            let ty = self.decls.place_ty(self.decls.types.resolve(ty));
            match unlabelled(&ty) {
                TypeExpr::Typestate(name, _) => TypeExpr::Named(name),
                ty => ty,
            }
        };
        let whole_ty = whole(ty);
        if found.is_some_and(|found| whole(&self.known(found)) == whole_ty) {
            return;
        }
        if let (TypeExpr::Union(types), Some(found)) = (&whole_ty, found) {
            // No engine knows which of two types with the same values it is, so it must be right for
            // both.
            for ty in types.iter().filter(|ty| self.fits(found, ty).is_some()) {
                self.assert_conditions(ty, name, Known::ToRunOnly, checks);
                self.assert_parts_of(ty, Some(found), name, span, checks);
            }
            return;
        }
        self.assert_type_args(&whole_ty, name, span, checks);
    }

    /// Whether the type `base` with these fields contains itself, like a list. Then it has no fixed
    /// depth, and `check_elements` refuses to convert it.
    pub(super) fn holds_itself(
        &self,
        base: &str,
        type_params: &[String],
        fields: &[FieldDef],
    ) -> bool {
        let is_same = |ty: &TypeExpr| base_name(&ty.display()) == base;
        // A type parameter is not the type with its name.
        let open = type_params.iter().map(|p| (p.clone(), TypeExpr::Unit));
        let open = open.collect();
        let mut types = fields.iter().map(|f| subst_type_expr(&f.ty, &open));
        types.any(|ty| self.decls.types.has_part(&ty, &is_same))
    }

    fn assert_type_args(&self, ty: &TypeExpr, name: &str, span: Span, checks: &mut Vec<Stmt>) {
        let ty = unlabelled(self.decls.types.resolve(ty));
        let Some((base, args)) = parse_generic_inst_str(&ty.display()) else {
            return;
        };
        let subst = |type_params: &[String]| -> Subst {
            type_params.iter().cloned().zip(args.clone()).collect()
        };
        if let Some((type_params, fields)) = self.decls.structs.get(&base) {
            if !self.holds_itself(&base, type_params, fields) {
                self.assert_fields(fields, &subst(type_params), name, span, checks);
            }
        } else if let Some(def) = self.decls.enums.get(&base) {
            let mut variants = def.variants.iter();
            if variants.any(|v| self.holds_itself(&base, &def.type_params, &v.fields)) {
                return;
            }
            let subst = subst(&def.type_params);
            let mut arms = Vec::new();
            for variant in &def.variants {
                let bind = self.part_name(name, &variant.name);
                let mut checks = Vec::new();
                self.assert_fields(&variant.fields, &subst, &bind, span, &mut checks);
                if !checks.is_empty() {
                    let pattern = Pattern::Variant {
                        typestate: ty.display(),
                        variant: variant.name.clone(),
                        bind: Some(bind),
                        payload: false,
                    };
                    arms.push((pattern, checks));
                }
            }
            if !arms.is_empty() {
                if arms.len() < def.variants.len() {
                    arms.push((Pattern::Wildcard, Vec::new()));
                }
                let arms = arms.into_iter().map(|(pattern, checks)| MatchArm {
                    pattern,
                    guard: None,
                    body: block_expr(checks, Some(Expr::UnitLit(span)), span),
                    span,
                });
                let expr = Expr::Match {
                    scrutinee: Box::new(Expr::Var(name.into(), span)),
                    arms: arms.collect(),
                    span,
                };
                checks.push(Stmt::ExprStmt { expr, span });
            }
        }
    }

    /// Checks the fields of `name` whose types have a type parameter in `subst`.
    fn assert_fields(
        &self,
        fields: &[FieldDef],
        subst: &Subst,
        name: &str,
        span: Span,
        checks: &mut Vec<Stmt>,
    ) {
        for field in fields {
            let ty = subst_type_expr(&field.ty, subst);
            if ty == field.ty {
                continue;
            }
            let part = self.part_name(name, &field.name);
            let mut of_part = Vec::new();
            self.assert_conditions(&ty, &part, Known::ToRunOnly, &mut of_part);
            self.assert_type_args(&ty, &part, span, &mut of_part);
            if !of_part.is_empty() {
                let value = read_field(name, &field.name, span);
                let ty = (!self.in_proof()).then_some(ty);
                checks.push(let_stmt(&part, ty, value, span));
                checks.append(&mut of_part);
            }
        }
    }

    /// The name of the variable for the part `field` of the variable `of`.
    fn part_name(&self, of: &str, field: &str) -> String {
        // A report shows the one in a proof, and a backend cannot take the dot. A program can write
        // neither: a check in its scope must not hide a variable.
        if self.in_proof() {
            format!("{of}.{field}")
        } else {
            format!("${}_{field}", of.trim_start_matches('$'))
        }
    }

    /// Checks the arguments of a call. `types` are their own types, and `params` the ones of their
    /// places.
    pub(super) fn check_args(
        &mut self,
        callee: Callee,
        args: &mut [CallArg],
        params: &[TypeExpr],
        types: &[Option<TypeExpr>],
    ) {
        if self.refinements.is_none() {
            return;
        }
        for (nth, (arg, param)) in args.iter_mut().zip(params).enumerate() {
            let found = types[nth].as_ref();
            if arg.mode == ParamMode::Mut {
                self.check_written(&arg.expr, param);
                continue;
            }
            match callee {
                Callee::Function(declared) if declared[nth] != *param => {
                    self.check_value(&mut arg.expr, param, found, Known::ToRunOnly);
                }
                Callee::Function(_) | Callee::GetOr => {
                    let param = &self.known(param);
                    self.check_elements(param, found, arg.expr.span());
                    let name = self.value_name(&arg.expr);
                    let mut checks = Vec::new();
                    self.assert_parts_of(param, found, &name, arg.expr.span(), &mut checks);
                    let ty = self.checked_ty(param, found);
                    self.with_checks(&mut arg.expr, ty, name, checks);
                }
                Callee::Value => {
                    self.check_value(&mut arg.expr, param, found, Known::ToProof);
                }
                Callee::Extern if !is_compact(param) => {
                    self.check_value(&mut arg.expr, param, found, Known::ToProof);
                }
                Callee::Vec if !check_store(param, &arg.expr) => {}
                Callee::Vec | Callee::Container => {
                    self.check_value(&mut arg.expr, param, found, Known::ToRunOnly);
                }
                Callee::Extern | Callee::Reader => {}
            }
        }
    }

    /// Checks the place `e` after a call that wrote a value of type `written` to it.
    fn check_written(&mut self, e: &Expr, written: &TypeExpr) {
        let written = self.known(written);
        let ty = self.type_of(e, &[]);
        if let Some(ty) = ty.filter(|ty| *ty != written) {
            self.check_elements(&ty, Some(&written), e.span());
            let known = self.known_place(e, &ty);
            self.check_path(e, |pass, name, checks| {
                pass.assert_conditions(&ty, name, known, checks);
                pass.assert_parts_of(&ty, Some(&written), name, e.span(), checks);
            });
        }
        if let Expr::FieldAccess { expr, .. } = e {
            self.check_owner(expr);
        }
    }

    /// Checks the place `e` after a write to a part of it.
    pub(super) fn check_owner(&mut self, e: &Expr) {
        if let Some(ty) = self.type_of(e, &[]) {
            let known = self.known_place(e, &ty);
            self.check_path(e, |pass, name, checks| {
                pass.assert_conditions(&ty, name, known, checks);
            });
        }
        if let Expr::FieldAccess { expr, .. } = e {
            self.check_owner(expr);
        }
    }

    /// Adds the checks that `assert` makes for a variable with the value in the place `e`.
    fn check_path(&mut self, e: &Expr, assert: impl Fn(&Self, &str, &mut Vec<Stmt>)) {
        let mut root = e;
        while let Expr::FieldAccess { expr, .. } = root {
            root = expr;
        }
        // The other forms are a copy, which nothing reads after the call.
        if !matches!(root, Expr::Var(..)) {
            return;
        }
        let mut checks = Vec::new();
        if let Expr::Var(name, _) = e {
            assert(self, name, &mut checks);
            self.written.append(&mut checks);
            return;
        }
        let (name, span) = (self.value_name(e), e.span());
        assert(self, &name, &mut checks);
        if !checks.is_empty() {
            checks.insert(0, let_stmt(&name, None, e.clone(), span));
            let expr = block_expr(checks, None, span);
            self.written.push(Stmt::ExprStmt { expr, span });
        }
    }

    /// Checks the receiver of a call of `method`, if it can write to it.
    pub(super) fn check_receiver(&mut self, receiver: &Expr, method: &str) {
        if self.refinements.is_none() {
            return;
        }
        let Some(ty) = self.type_of(receiver, &[]) else {
            return;
        };
        let ty = self.decls.types.resolve(&ty).display();
        let methods = self
            .decls
            .methods
            .get(&(base_name(&ty).to_string(), method.to_string()));
        if methods.is_some_and(|methods| methods.iter().any(|m| m.writes_self)) {
            self.check_owner(receiver);
        }
    }

    /// Does the checks that `e` caused since there were `start` of them, right after it.
    pub(super) fn check_after(&mut self, e: &mut Expr, start: usize, ty: Option<&TypeExpr>) {
        let mut checks = self.written.split_off(start);
        if checks.is_empty() {
            return;
        }
        let span = e.span();
        let call = std::mem::replace(e, Expr::UnitLit(span));
        if ty == Some(&TypeExpr::Unit) {
            checks.insert(0, Stmt::ExprStmt { expr: call, span });
            *e = block_expr(checks, None, span);
        } else {
            let ty = ty.map(|ty| self.known(ty));
            checks.insert(0, let_stmt(RESULT, ty, call, span));
            *e = block_expr(checks, Some(Expr::Var(RESULT.into(), span)), span);
        }
    }

    /// Checks `target op value`, where `target` has the type `place` and `value` the type `found`.
    pub(super) fn check_assigned(
        &mut self,
        target: &mut LValue,
        op: &mut AssignOp,
        value: &mut Expr,
        [place, found]: [Option<TypeExpr>; 2],
        span: Span,
    ) {
        if self.refinements.is_none() {
            return;
        }
        if place.is_none() && !matches!(target, LValue::Var(..)) {
            // The checker refuses such a write. If it does not, a missing check must not go unseen.
            assert_parts(Expr::BoolLit(false, span), &mut self.after);
        }
        let in_vec = match target {
            LValue::Index { base, .. } => {
                let container = self.in_scope(base).flatten();
                container.is_some_and(|ty| is_vec(self.decls.types.resolve(&ty)))
            }
            _ => false,
        };
        let place = place.filter(|ty| {
            !in_vec || !is_packed(ty) || (*op == AssignOp::Assign && check_store(ty, value))
        });
        if let Some(ty) = &place {
            if let LValue::Var(name, _) = target {
                if *op == AssignOp::Assign {
                    self.check_variable(name, value, ty, found.as_ref());
                } else {
                    let mut checks = Vec::new();
                    self.assert_conditions(ty, name, Known::ToProof, &mut checks);
                    self.after.append(&mut checks);
                }
                return;
            }
            let known = match target {
                LValue::Field { base, field, .. } => {
                    self.known_place(&read_field(base, field, span), ty)
                }
                LValue::Index { .. } => Known::ToRunOnly,
                LValue::Var(..) | LValue::TableField { .. } => Known::ToProof,
            };
            if !self.in_proof() || known == Known::ToRunOnly {
                self.write_out(target, op, value, ty, span);
            }
            self.check_value(value, ty, found.as_ref(), known);
        }
        if let LValue::Field { base, span, .. } | LValue::Index { base, span, .. } = target {
            let start = self.written.len();
            self.check_owner(&Expr::Var(base.clone(), *span));
            let mut checks = self.written.split_off(start);
            self.after.append(&mut checks);
        }
    }

    /// Makes `target op= value` an assignment of the whole value, if it has a condition. The key of
    /// `target` still runs once and first, then `value`, and then the read of `target`.
    fn write_out(
        &mut self,
        target: &mut LValue,
        op: &mut AssignOp,
        value: &mut Expr,
        ty: &TypeExpr,
        span: Span,
    ) {
        let bin = match op {
            AssignOp::Assign => return,
            AssignOp::AddAssign => BinOp::Add,
            AssignOp::SubAssign => BinOp::Sub,
        };
        if self.conditions(ty, VALUE).is_empty() {
            return;
        }
        let mut run_first = |name: &str, e: &mut Expr| {
            let var = Expr::Var(name.into(), span);
            let e = std::mem::replace(e, var.clone());
            self.before.push(let_stmt(name, None, e, span));
            Box::new(var)
        };
        let old = match target {
            LValue::Var(name, _) => Expr::Var(name.clone(), span),
            LValue::Field { base, field, .. } => read_field(base, field, span),
            LValue::TableField {
                table, key, field, ..
            } => Expr::FieldAccess {
                expr: Box::new(Expr::TableIndex {
                    table: table.clone(),
                    key: run_first(KEY, key),
                    span,
                }),
                field: field.clone(),
                span,
            },
            LValue::Index { base, index, .. } => Expr::TableIndex {
                table: base.clone(),
                key: run_first(KEY, index),
                span,
            },
        };
        let by = run_first(BY, value);
        *value = Expr::Binary {
            op: bin,
            lhs: Box::new(old),
            rhs: by,
            span,
        };
        *op = AssignOp::Assign;
    }

    /// Checks the arguments of `table.insert(..)`: a value for each column, or one struct that has
    /// the columns. `types` are the types of the arguments.
    pub(super) fn check_row(
        &mut self,
        table: &str,
        args: &mut [CallArg],
        types: &[Option<TypeExpr>],
    ) {
        let Some(columns) = self.decls.tables.get(table) else {
            return;
        };
        let given = columns.iter().map(|column| {
            let field = Expr::FieldAccess {
                expr: Box::new(operand(0)),
                field: column.name.clone(),
                span: Span::default(),
            };
            self.type_of(&field, types.get(..1)?)
        });
        let given: Vec<_> = given.collect();
        let (Some(Some(row_ty)), [row], true) =
            (types.first(), &mut *args, given.iter().any(Option::is_some))
        else {
            for ((arg, column), found) in args.iter_mut().zip(columns).zip(types) {
                self.check_value(&mut arg.expr, &column.ty, found.as_ref(), Known::ToProof);
            }
            return;
        };
        let span = row.expr.span();
        let mut checks = Vec::new();
        for (column, found) in columns.iter().zip(given) {
            let Some(found) = found else { continue };
            let part = self.part_name(VALUE, &column.name);
            let mut of_part = Vec::new();
            self.assert_conditions(&column.ty, &part, Known::ToProof, &mut of_part);
            self.check_elements(&column.ty, Some(&found), span);
            self.assert_parts_of(&column.ty, Some(&found), &part, span, &mut of_part);
            if !of_part.is_empty() {
                let value = read_field(VALUE, &column.name, span);
                checks.push(let_stmt(&part, Some(column.ty.clone()), value, span));
                checks.append(&mut of_part);
            }
        }
        self.with_checks(&mut row.expr, row_ty, VALUE.into(), checks);
    }
}
