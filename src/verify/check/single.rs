//! Where a program writes `f32`. A value of a program is an `f64`: only the elements of a container
//! and the values that C and the GPU take have 32 bits. So an `f32` anywhere else would not do what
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
        Item::TypeAlias(a) => Some((a.name.as_str(), &a.base_ty)),
        _ => None,
    });
    let mut pass = Values {
        aliases: aliases.collect(),
        symbol: String::new(),
        errors: Vec::new(),
    };
    for item in &m.items {
        pass.item(item);
    }
    pass.errors
}

struct Values<'a> {
    aliases: BTreeMap<&'a str, &'a TypeExpr>,
    symbol: String,
    errors: Vec<Diagnostic>,
}

impl<'a> Values<'a> {
    fn item(&mut self, item: &'a Item) {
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
            Item::ExternFn(_) | Item::TypeAlias(_) => {}
        }
    }

    fn function(&mut self, f: &FnDef) {
        self.signature(&f.name, &f.params, &f.ret_ty, f.span);
        self.body(f);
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
                // The elements of an array `[f32; n]`.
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
                message: format!("{what} cannot be an `f32`: it holds 64 bits"),
                suggestions: vec![
                    "write `f64`. `Vec<f32>` stores its elements in 32 bits, and an `extern fn` takes an `f32`"
                        .into(),
                ],
                quick_fix: None,
                auto_patches: vec![],
            });
        }
    }

    /// Whether a value of the type `ty` is an `f32`, or holds one that is not the element of a
    /// container. A generic type of the program can use its argument for either.
    fn holds_single(&self, ty: &TypeExpr, depth: usize) -> bool {
        // An alias can name itself. That is an error of its own.
        if depth > 32 {
            return false;
        }
        let holds = |ty: &TypeExpr| self.holds_single(ty, depth + 1);
        match ty {
            TypeExpr::Named(name) => {
                match (parse_generic_inst_str(name), self.aliases.get(&**name)) {
                    (Some((base, args)), _) => keeps_value(&base) && args.iter().any(holds),
                    (None, Some(ty)) => holds(ty),
                    (None, None) => name == SINGLE,
                }
            }
            TypeExpr::Typestate(base, arg) => {
                keeps_value(base) && holds(&TypeExpr::Named(arg.clone()))
            }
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
}

/// Whether the generic type `base` holds its arguments as values.
fn keeps_value(base: &str) -> bool {
    matches!(base, "Option" | "Result" | "Tuple2" | "Tuple3" | "Tuple4")
}
