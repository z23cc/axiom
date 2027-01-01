//! Where a program writes `f32`. A value of a program is an `f64`: only the elements of a `Vec` and
//! the values that C and the GPU take have 32 bits. So an `f32` anywhere else would not do what
//! it says.
use super::*;
use crate::frontend::fn_key::visit_strings;
use crate::opt::generic_types::parse_generic_inst_str;
use crate::opt::walk::{Part, expr_parts, stmt_parts};

const SINGLE: &str = "f32";

/// Checks the program as it is written, before the types of its values are known.
pub(super) fn values(m: &Module) -> Vec<Diagnostic> {
    let mut is_named = false;
    visit_strings(&m.items, |text| is_named |= text.contains(SINGLE));
    if !is_named {
        return Vec::new();
    }
    let aliases = m.items.iter().filter_map(|item| match item {
        Item::TypeAlias(a) => Some((a.name.as_str(), a)),
        _ => None,
    });
    let mut pass = Values {
        aliases: aliases.collect(),
        type_params: Vec::new(),
        symbol: String::new(),
        errors: Vec::new(),
    };
    for item in &m.items {
        pass.item(item);
    }
    pass.errors
}

struct Values<'a> {
    aliases: BTreeMap<&'a str, &'a RefinementTypeDef>,
    /// Of the item that is checked. One hides the alias of the same name.
    type_params: Vec<String>,
    symbol: String,
    errors: Vec<Diagnostic>,
}

impl<'a> Values<'a> {
    fn item(&mut self, item: &'a Item) {
        self.type_params = match item {
            Item::Struct(s) => s.type_params.clone(),
            Item::Typestate(t) => t.type_params.clone(),
            Item::Impl(i) => i.type_params.clone(),
            _ => Vec::new(),
        };
        match item {
            // A table gives the values of its columns to a kernel.
            Item::Fn(f) if f.tier == Tier::Gpu => self.body(f),
            Item::Fn(f) => self.function(f),
            Item::Impl(i) => i.methods.iter().for_each(|f| self.function(f)),
            Item::Trait(t) => {
                for f in &t.methods {
                    self.signature(&f.name, &f.params, &f.ret_ty, f.span);
                }
            }
            Item::Effect(e) => {
                for op in &e.ops {
                    self.signature(&op.name, &op.params, &op.ret_ty, op.span);
                }
            }
            Item::Struct(s) => self.fields(&s.name, &s.fields),
            Item::Table(t) => self.fields(&t.declared, &t.fields),
            Item::Typestate(t) => {
                for variant in &t.variants {
                    self.fields(&t.name, &variant.fields);
                }
            }
            Item::Test(t) => {
                self.symbol.clone_from(&t.name);
                self.block(&mut t.body.clone());
            }
            // C takes and returns the `f32` itself in 32 bits.
            Item::ExternFn(f) => {
                self.symbol.clone_from(&f.name);
                for p in &f.params {
                    if !self.names_single(&p.ty) {
                        self.check(&p.ty, &format!("the parameter `{}`", p.name), p.span);
                    }
                }
                if !self.names_single(&f.ret_ty) {
                    self.check(&f.ret_ty, &format!("the result of `{}`", f.name), f.span);
                }
            }
            Item::TypeAlias(_) => {}
        }
    }

    fn function(&mut self, f: &FnDef) {
        let outer = self.type_params.len();
        self.type_params.extend_from_slice(&f.type_params);
        self.signature(&f.name, &f.params, &f.ret_ty, f.span);
        self.body(f);
        self.type_params.truncate(outer);
    }

    fn body(&mut self, f: &FnDef) {
        self.symbol.clone_from(&f.name);
        self.block(&mut f.body.clone());
        for clause in f.requires.iter().chain(&f.ensures).chain(&f.decreases) {
            self.expr(&mut clause.clone());
        }
    }

    fn signature(&mut self, name: &str, params: &[Param], ret: &TypeExpr, span: Span) {
        self.symbol = name.into();
        for p in params {
            self.check(&p.ty, &format!("the parameter `{}`", p.name), p.span);
        }
        self.check(ret, &format!("the result of `{name}`"), span);
    }

    fn fields(&mut self, owner: &str, fields: &[FieldDef]) {
        self.symbol = owner.into();
        for field in fields {
            self.check(
                &field.ty,
                &format!("the field `{}`", field.name),
                field.span,
            );
        }
    }

    fn block(&mut self, block: &mut Block) {
        for stmt in &mut block.stmts {
            if let Stmt::Let {
                name,
                ty: Some(ty),
                span,
                ..
            } = stmt
                // The parts of an array, which has its type from a declaration.
                && !name.starts_with("__array_")
            {
                self.check(ty, &format!("the variable `{name}`"), *span);
            }
            stmt_parts(stmt, &mut |part| self.part(part));
        }
        if let Some(tail) = &mut block.tail {
            self.expr(tail);
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        let (name, span) = match &*e {
            Expr::StructLit { name, span, .. }
            | Expr::VariantLit {
                typestate: name,
                span,
                ..
            }
            | Expr::MethodCall {
                receiver: name,
                span,
                ..
            } => (name.as_str(), *span),
            _ => ("", e.span()),
        };
        // An array has its type from a declaration.
        if name.contains('<') && !name.starts_with("AxiomFixedArray") {
            let what = format!("the type `{name}`");
            self.check(&TypeExpr::Named(name.into()), &what, span);
        }
        expr_parts(e, &mut |part| self.part(part));
    }

    fn part(&mut self, part: Part<'_>) {
        match part {
            Part::Expr(e) => self.expr(e),
            Part::Block(b) => self.block(b),
        }
    }

    fn check(&mut self, ty: &TypeExpr, what: &str, span: Span) {
        if self.holds_single(ty, 0) {
            self.errors.push(Diagnostic {
                code: "F32_VALUE".into(),
                severity: "ERROR".into(),
                symbol: self.symbol.clone(),
                line: span.line,
                col: span.col,
                message: format!("{what} cannot be or hold an `f32`, which would take 64 bits there"),
                suggestions: vec![
                    "write `f64`. `Vec<f32>` stores its elements in 32 bits, and an `extern fn` takes an `f32`"
                        .into(),
                ],
                quick_fix: None,
                auto_patches: vec![],
            });
        }
    }

    /// Whether a value of the type `ty` is an `f32`, or is made for one. Only a `Vec` stores it in 32
    /// bits. Every other type that gets it as an argument has an `f64` in its place.
    fn holds_single(&self, ty: &TypeExpr, depth: usize) -> bool {
        // An alias can name itself. That is an error of its own.
        if depth > 32 {
            return false;
        }
        let holds = |ty: &TypeExpr| self.holds_single(ty, depth + 1);
        let held_by =
            |base: &str, arg: &TypeExpr| !(base == "Vec" && self.is_single(arg)) && holds(arg);
        match ty {
            TypeExpr::Named(name) if self.type_params.contains(name) => false,
            TypeExpr::Named(name) => {
                match (parse_generic_inst_str(name), self.aliases.get(&**name)) {
                    (Some((base, args)), _) => args.iter().any(|arg| held_by(&base, arg)),
                    (None, Some(alias)) => holds(&alias.base_ty),
                    (None, None) => name == SINGLE,
                }
            }
            TypeExpr::Typestate(base, arg) => held_by(base, &TypeExpr::Named(arg.clone())),
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => holds(inner),
            TypeExpr::Union(items) => items.iter().any(holds),
            TypeExpr::Fn { params, ret, .. } => params.iter().any(holds) || holds(ret),
            TypeExpr::I64
            | TypeExpr::U64
            | TypeExpr::F64
            | TypeExpr::Bool
            | TypeExpr::Str
            | TypeExpr::Unit
            | TypeExpr::Key(_) => false,
        }
    }

    /// Whether `ty` is `f32` or a name for it.
    fn names_single(&self, ty: &TypeExpr) -> bool {
        let mut ty = ty;
        for _ in 0..=self.aliases.len() {
            match ty {
                TypeExpr::Named(name) => match self.aliases.get(&**name) {
                    Some(alias) => ty = &alias.base_ty,
                    None => return name == SINGLE,
                },
                TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => ty = inner,
                _ => return false,
            }
        }
        false
    }

    /// Whether `ty` is `f32` or a name for it without a condition, which a `Vec` stores as an `f64`.
    fn is_single(&self, ty: &TypeExpr) -> bool {
        let mut ty = ty;
        for _ in 0..=self.aliases.len() {
            let TypeExpr::Named(name) = ty else {
                return false;
            };
            if self.type_params.contains(name) {
                return false;
            }
            match self.aliases.get(&**name) {
                Some(alias) if matches!(alias.predicate, Expr::BoolLit(true, _)) => {
                    ty = &alias.base_ty
                }
                Some(_) => return false,
                None => return name == SINGLE,
            }
        }
        false
    }
}
