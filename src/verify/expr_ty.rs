//! Static type of an expression, for the passes that need one while the checker is not running.
//!
//! It follows `Checker::check_expr` but reports nothing. `None` means that the type is not
//! known. A pass must not read that as `u64`: an `i64` typed as `u64` still compiles, and then
//! divides, compares and shifts as unsigned.

use super::check::{parse_channel_elem_ty, parse_map_kv_tys};
use crate::ast::*;
use crate::opt::generic_types::{
    generic_instance, parse_generic_inst_str, subst_type_expr, unify_type_params, Aliases,
};
use std::collections::{BTreeMap, BTreeSet};

/// What the code around an expression says about a name: `None` if it is not a variable, and
/// `Some(None)` if it is a variable of unknown type.
pub(crate) type VarTy = Option<Option<TypeExpr>>;

/// A call by the name of a closure runs the closure, even if a function has the same name. Any
/// other variable does not hide the function. A variable of unknown type may be a closure.
pub(crate) fn hides_fn(var: &VarTy) -> bool {
    match var {
        None => false,
        Some(None) => true,
        Some(Some(ty)) => closure_sig(ty).is_some(),
    }
}

const CLOSURE_PARAM: &str = "__Param";

/// The name of the type of parameter `nth` of a closure in a variable. Each call decides the type.
fn closure_param(nth: usize) -> String {
    format!("{CLOSURE_PARAM}{nth}")
}

/// The name of the type that `join` gives for its arguments. One of them is a `closure_param`.
const JOIN: &str = "__Join";

/// Whether only a call of the closure decides `ty`.
fn is_closure_param(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Named(name)
        if name.starts_with(CLOSURE_PARAM) || name.starts_with(JOIN))
}

fn open_join(types: Vec<TypeExpr>) -> TypeExpr {
    let mut parts = Vec::new();
    for ty in types {
        let nested = match &ty {
            TypeExpr::Named(name) if name.starts_with(JOIN) => parse_generic_inst_str(name),
            _ => None,
        };
        for part in nested.map_or(vec![ty], |(_, parts)| parts) {
            if !parts.contains(&part) {
                parts.push(part);
            }
        }
    }
    if let [part] = parts.as_slice() {
        return part.clone();
    }
    let parts: Vec<_> = parts.iter().map(TypeExpr::display).collect();
    TypeExpr::Named(format!("{JOIN}<{}>", parts.join(",")))
}

/// The types of the parameters of a closure of type `ty`, and what it returns. In a variable, the
/// checker takes the parameters of a closure as `u64`. `expr_ty` names them `closure_param` in
/// what the closure returns.
pub(crate) fn closure_sig(ty: &TypeExpr) -> Option<(Vec<TypeExpr>, TypeExpr)> {
    let TypeExpr::Named(name) = ty else {
        return None;
    };
    let Some(sig) = name.strip_prefix("__Closure<") else {
        return ty.parse_fn_type();
    };
    let (arity, ret) = sig.strip_suffix('>')?.split_once(',')?;
    let params = vec![TypeExpr::U64; arity.parse().ok()?];
    Some((params, TypeExpr::parse(ret)))
}

/// Classification of an `Option`-like or `Result`-like enum for `?` (`Expr::Try`) propagation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TryKind {
    Option {
        enum_name: String,
        ok_ty: TypeExpr,
        some_field: String,
    },
    Result {
        enum_name: String,
        ok_ty: TypeExpr,
        err_ty: TypeExpr,
        ok_field: String,
        err_field: String,
    },
}

/// Inspects an enum's name and variants to determine whether `?` treats it as an `Option` or
/// `Result` propagation carrier. Works identically on stdlib `Option`/`Result`, monomorphized
/// `Option$T`/`Result$T$E`, and user-defined `Option`/`Result` enums with custom field names.
pub(crate) fn classify_try_variants(
    enum_name: &str,
    variants: &[StateVariant],
    subst: &BTreeMap<String, TypeExpr>,
) -> Option<TryKind> {
    let base = base_name(enum_name);
    let is_option_name = base == "Option" || base.starts_with("Option$");
    let is_result_name = base == "Result" || base.starts_with("Result$");
    if is_option_name {
        let some_v = variants.iter().find(|v| v.name == "Some")?;
        let none_v = variants.iter().find(|v| v.name == "None")?;
        if some_v.fields.len() == 1 && none_v.fields.is_empty() {
            let f = &some_v.fields[0];
            return Some(TryKind::Option {
                enum_name: enum_name.to_string(),
                ok_ty: subst_type_expr(&f.ty, subst),
                some_field: f.name.clone(),
            });
        }
    }
    if is_result_name {
        let ok_v = variants.iter().find(|v| v.name == "Ok")?;
        let err_v = variants.iter().find(|v| v.name == "Err")?;
        if ok_v.fields.len() == 1 && err_v.fields.len() == 1 {
            let ok_f = &ok_v.fields[0];
            let err_f = &err_v.fields[0];
            return Some(TryKind::Result {
                enum_name: enum_name.to_string(),
                ok_ty: subst_type_expr(&ok_f.ty, subst),
                err_ty: subst_type_expr(&err_f.ty, subst),
                ok_field: ok_f.name.clone(),
                err_field: err_f.name.clone(),
            });
        }
    }
    None
}

/// `Box` of `Box<u64>`.
pub(crate) fn base_name(ty: &str) -> &str {
    ty.split_once('<').map_or(ty, |(base, _)| base).trim()
}

/// The type of the variable of `for v in start..end`, for bounds of these resolved types. A `u64`
/// bound converts to `i64` but not back.
pub(crate) fn range_var_ty(start: &TypeExpr, end: &TypeExpr) -> TypeExpr {
    if [start, end].contains(&&TypeExpr::I64) {
        TypeExpr::I64
    } else {
        TypeExpr::U64
    }
}

const PIPELINE: &str = "pipeline of ";

/// The type of a range, or of what `map` and `filter` make of one, that gives values of type
/// `elem`. A `Vec` can keep these values if they are `u64`, and it keeps a key as its number and
/// `()` as 0. Any other pipeline is only a loop, so its type has a name that a program cannot
/// write.
pub(crate) fn pipeline_ty(elem: &TypeExpr) -> TypeExpr {
    TypeExpr::Named(match elem {
        TypeExpr::U64 | TypeExpr::Key(_) | TypeExpr::Unit => "Vec".into(),
        elem => format!("{PIPELINE}{}", elem.display()),
    })
}

/// The type of the values that a pipeline of type `ty` gives.
pub(crate) fn pipeline_elem_ty(ty: &TypeExpr) -> Option<TypeExpr> {
    match ty {
        TypeExpr::Named(n) if n == "Vec" => Some(TypeExpr::U64),
        TypeExpr::Named(n) => n.strip_prefix(PIPELINE).map(TypeExpr::parse),
        _ => None,
    }
}

pub(crate) fn is_pipeline_method(method: &str) -> bool {
    matches!(
        method,
        "map" | "filter" | "collect" | "sum" | "count" | "fold" | "any" | "all" | "find"
    )
}

/// The type of the accumulator of `fold(init, |acc, x| ...)` for resolved types. `returned` says
/// what the closure returns for an accumulator of some type. `Err` is a type that does not fit.
pub(crate) fn fold_ty(
    init: TypeExpr,
    mut returned: impl FnMut(&TypeExpr) -> TypeExpr,
) -> Result<TypeExpr, TypeExpr> {
    let first = returned(&init);
    match (&init, &first) {
        // `fold(0, |acc, x| acc + x)` over `i64`.
        (TypeExpr::U64, TypeExpr::I64) => match returned(&first) {
            TypeExpr::U64 | TypeExpr::I64 => Ok(first),
            other => Err(other),
        },
        (TypeExpr::I64, TypeExpr::U64) => Ok(init),
        _ if first == init => Ok(init),
        _ if is_closure_param(&first) => Ok(open_join(vec![init, first])),
        _ => Err(first),
    }
}

type Subst = BTreeMap<String, TypeExpr>;

/// Whether `ty` has one of the `type_params` that are not `known`.
pub(crate) fn is_open(ty: &TypeExpr, type_params: &[String], known: &Subst) -> bool {
    let unknown = type_params.iter().filter(|tp| !known.contains_key(*tp));
    let blank: Subst = unknown.map(|tp| (tp.clone(), TypeExpr::Unit)).collect();
    !blank.is_empty() && subst_type_expr(ty, &blank) != *ty
}

struct Signature {
    type_params: Vec<String>,
    /// Without the `self` of a method.
    params: Vec<TypeExpr>,
    ret: TypeExpr,
}

impl Signature {
    fn new(f: &FnDef, params: &[Param]) -> Self {
        Signature {
            type_params: f.type_params.clone(),
            params: params.iter().map(|p| p.ty.clone()).collect(),
            ret: f.ret_ty.clone(),
        }
    }

    fn of_method(f: &FnDef) -> Self {
        let has_self = f.params.first().is_some_and(|p| p.name == "self");
        Self::new(f, &f.params[usize::from(has_self)..])
    }
}

/// The declarations of a module that give a type to an expression.
#[derive(Default)]
pub(crate) struct DeclaredTypes {
    aliases: Aliases,
    /// Structs, and tables (a table row reads as a struct named after the table), with their
    /// type parameters.
    fields: BTreeMap<String, (Vec<String>, Vec<FieldDef>)>,
    variants: BTreeMap<String, (Vec<String>, Vec<StateVariant>)>,
    /// The names in `variants` whose values have one owner, who must know the state.
    linear: BTreeSet<String>,
    /// The names in `fields` that are tables.
    tables: BTreeSet<String>,
    effects: BTreeMap<String, Vec<EffectOpDef>>,
    externs: BTreeMap<String, ExternFnDef>,
    fns: BTreeMap<String, Signature>,
    /// By the name of the type without its arguments, and the name of the method.
    methods: BTreeMap<(String, String), Vec<Method>>,
    /// By the name of the method, what each trait that has it says that it returns.
    trait_methods: BTreeMap<String, Vec<TypeExpr>>,
}

/// The types that a function gets as an argument of a call, with `None` for one that the call does
/// not decide.
pub(crate) type Takes = Vec<Option<TypeExpr>>;

struct Method {
    /// `Box<T>` in `impl<T> Get for Box<T>`.
    target: TypeExpr,
    type_params: Vec<String>,
    sig: Signature,
}

impl DeclaredTypes {
    pub(crate) fn of(m: &Module) -> Self {
        let mut types = DeclaredTypes {
            aliases: Aliases::of(m),
            ..DeclaredTypes::default()
        };
        for item in &m.items {
            types.record(item);
        }
        types
    }

    fn record(&mut self, item: &Item) {
        match item {
            Item::Struct(s) => {
                let def = (s.type_params.clone(), s.fields.clone());
                self.fields.insert(s.name.clone(), def);
            }
            Item::Table(t) => {
                self.tables.insert(t.name.clone());
                self.fields
                    .insert(t.name.clone(), (Vec::new(), t.fields.clone()));
            }
            Item::Typestate(t) => {
                let def = (t.type_params.clone(), t.variants.clone());
                self.variants.insert(t.name.clone(), def);
                if t.is_linear {
                    self.linear.insert(t.name.clone());
                }
            }
            Item::Effect(e) => {
                self.effects.insert(e.name.clone(), e.ops.clone());
            }
            Item::ExternFn(f) => {
                // A program may redeclare a stdlib symbol; the trusted declaration wins.
                if !self.extern_fn(&f.name).is_some_and(|e| e.trusted_stdlib) {
                    self.externs.insert(f.name.clone(), f.clone());
                }
            }
            Item::Fn(f) => self.record_fn(f),
            Item::Impl(im) => {
                let base = base_name(&im.target_ty).to_string();
                for f in &im.methods {
                    let method = Method {
                        target: TypeExpr::Named(im.target_ty.clone()),
                        type_params: im.type_params.clone(),
                        sig: Signature::of_method(f),
                    };
                    self.methods
                        .entry((base.clone(), f.name.clone()))
                        .or_default()
                        .push(method);
                }
            }
            Item::Trait(t) => {
                for f in &t.methods {
                    let returned = self.trait_methods.entry(f.name.clone()).or_default();
                    returned.push(f.ret_ty.clone());
                }
            }
            Item::TypeAlias(_) | Item::Test(_) => {}
        }
    }

    pub(crate) fn record_fn(&mut self, f: &FnDef) {
        let sig = Signature::new(f, &f.params);
        self.fns.insert(f.name.clone(), sig);
    }

    pub(crate) fn extern_fn(&self, name: &str) -> Option<&ExternFnDef> {
        self.externs.get(name)
    }

    /// The types of the parameters of the closure that `callee` takes as argument `nth`.
    pub(crate) fn closure_params(&self, callee: &str, nth: usize) -> Option<Vec<TypeExpr>> {
        let param = self.fns.get(callee)?.params.get(nth)?;
        Some(param.parse_fn_type()?.0)
    }

    /// What each argument of `call` gets, if it is a function.
    pub(crate) fn callbacks(
        &self,
        call: &Expr,
        outer: &dyn Fn(&str) -> VarTy,
    ) -> Vec<Option<Takes>> {
        self.typer(outer).callbacks(call).unwrap_or_default()
    }

    pub(super) fn is_effect(&self, name: &str) -> bool {
        self.effects.contains_key(name)
    }

    pub(crate) fn effect_op(&self, effect: &str, op: &str) -> Option<&EffectOpDef> {
        self.effects.get(effect)?.iter().find(|o| o.name == op)
    }

    /// The type of a field of a struct or table that has no type parameters.
    pub(crate) fn field(&self, owner: &str, field: &str) -> Option<&TypeExpr> {
        field_ty(&self.fields.get(owner)?.1, field)
    }

    pub(crate) fn variant_field(
        &self,
        typestate: &str,
        variant: &str,
        field: &str,
    ) -> Option<&TypeExpr> {
        let (_, variants) = self.variants.get(typestate)?;
        field_ty(&variants.iter().find(|v| v.name == variant)?.fields, field)
    }

    pub(crate) fn is_variant(&self, typestate: &str, variant: &str) -> bool {
        let variants = self.variants.get(base_name(typestate));
        variants.is_some_and(|(_, variants)| variants.iter().any(|v| v.name == variant))
    }

    /// The representation type behind aliases and security wrappers.
    pub(crate) fn resolve<'t>(&'t self, mut ty: &'t TypeExpr) -> &'t TypeExpr {
        // This ends, because `Aliases` leaves out the ones on a cycle.
        loop {
            ty = match ty {
                TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => inner,
                TypeExpr::Named(n) => match self.aliases.target(n) {
                    Some(target) => target,
                    None => return ty,
                },
                _ => return ty,
            };
        }
    }

    /// Whether `let b = a` makes `b` and `a` two names of one container, and not two values.
    pub(crate) fn is_container(&self, ty: &TypeExpr) -> bool {
        matches!(self.resolve(ty), TypeExpr::Named(name) if {
            let name = base_name(name);
            !self.fields.contains_key(name) && !self.variants.contains_key(name)
        })
    }

    /// The type of a vector literal with a first element of type `elem`.
    fn literal_ty(&self, elem: &TypeExpr) -> TypeExpr {
        let name = match elem {
            TypeExpr::Typestate(name, _) => name.clone(),
            elem => elem.display(),
        };
        TypeExpr::Named(match self.resolve(elem) {
            TypeExpr::F64 => "Vec<f64>".into(),
            TypeExpr::Str => "Vec<str>".into(),
            TypeExpr::Named(_) | TypeExpr::Typestate(..)
                if is_closure_param(elem)
                    || instance(&self.variants, &name).is_some()
                    || instance(&self.fields, &name).is_some() && !self.tables.contains(&name) =>
            {
                format!("Vec<{name}>")
            }
            _ => "Vec".into(),
        })
    }

    pub(crate) fn is_i64(&self, ty: &TypeExpr) -> bool {
        self.resolve(ty) == &TypeExpr::I64
    }

    /// Whether `is` holds for `ty`, or for the type of a value that a struct or an enum of this
    /// type has in itself.
    pub(crate) fn has_part(&self, ty: &TypeExpr, is: &dyn Fn(&TypeExpr) -> bool) -> bool {
        self.find_part(ty, is, &mut BTreeSet::new())
    }

    fn find_part(
        &self,
        ty: &TypeExpr,
        is: &dyn Fn(&TypeExpr) -> bool,
        seen: &mut BTreeSet<String>,
    ) -> bool {
        let ty = self.resolve(ty);
        if is(ty) {
            return true;
        }
        let name = match ty {
            TypeExpr::Union(types) => return types.iter().any(|ty| self.find_part(ty, is, seen)),
            TypeExpr::Named(name) => name.clone(),
            // `Payment<Pending>`, or `Box<Point>`, which parses like it.
            TypeExpr::Typestate(name, _) if instance(&self.variants, name).is_some() => {
                name.clone()
            }
            TypeExpr::Typestate(name, arg) => format!("{name}<{arg}>"),
            _ => return false,
        };
        if !seen.insert(name.clone()) {
            return false;
        }
        let mut in_fields = |fields: &[FieldDef], subst: &Subst| {
            let mut types = fields.iter().map(|f| subst_type_expr(&f.ty, subst));
            types.any(|ty| self.find_part(&ty, is, seen))
        };
        if let Some((fields, subst)) = instance(&self.fields, &name) {
            return in_fields(fields, &subst);
        }
        instance(&self.variants, &name).is_some_and(|(variants, subst)| {
            let mut fields = variants.iter().map(|v| &v.fields);
            fields.any(|fields| in_fields(fields, &subst))
        })
    }

    pub(crate) fn classify_try_ty(&self, ty: &TypeExpr) -> Option<TryKind> {
        let by_name = |name: &str| {
            let (variants, subst) = instance(&self.variants, name)?;
            classify_try_variants(name, variants, &subst)
        };
        match self.resolve(ty) {
            TypeExpr::Named(n) => by_name(n),
            TypeExpr::Typestate(ts, arg) => {
                // Distinguish `Option<Point>` (generic inst parsed as Typestate) from
                // `Option$u64.Some` (variant-narrowed enum value).
                if let Some((variants, subst)) = instance(&self.variants, ts) {
                    if variants.iter().any(|v| v.name == *arg) {
                        return classify_try_variants(ts, variants, &subst);
                    }
                }
                by_name(&format!("{ts}<{arg}>")).or_else(|| by_name(ts))
            }
            _ => None,
        }
    }

    pub(crate) fn expr_ty(&self, e: &Expr, outer: &dyn Fn(&str) -> VarTy) -> Option<TypeExpr> {
        self.typer(outer).expr(e)
    }

    /// The type of the variable of `for v in start..end`.
    pub(crate) fn range_ty(
        &self,
        start: &Expr,
        end: &Expr,
        outer: &dyn Fn(&str) -> VarTy,
    ) -> TypeExpr {
        let bound = |e| {
            let ty = self.expr_ty(e, outer).unwrap_or(TypeExpr::U64);
            self.resolve(&ty).clone()
        };
        range_var_ty(&bound(start), &bound(end))
    }

    pub(crate) fn block_ty(&self, b: &Block, outer: &dyn Fn(&str) -> VarTy) -> Option<TypeExpr> {
        self.typer(outer).branch(b)
    }

    pub(crate) fn match_ty(
        &self,
        scrutinee: &Expr,
        arms: &[MatchArm],
        outer: &dyn Fn(&str) -> VarTy,
    ) -> Option<TypeExpr> {
        self.typer(outer).arms(scrutinee, arms)
    }

    fn typer<'a, 'e>(&'a self, outer: &'a dyn Fn(&str) -> VarTy) -> Typer<'a, 'e> {
        Typer {
            types: self,
            outer,
            locals: Vec::new(),
        }
    }

    /// The type of `name` in a value of type `owner`.
    fn member(&self, owner: &TypeExpr, name: &str) -> Option<TypeExpr> {
        let of_struct = |owner: &str| {
            let (fields, subst) = instance(&self.fields, owner)?;
            Some(subst_type_expr(field_ty(fields, name)?, &subst))
        };
        match self.resolve(owner) {
            TypeExpr::Named(owner) => of_struct(owner),
            TypeExpr::Typestate(ts, variant) => {
                let of_variant = || {
                    let (variants, subst) = instance(&self.variants, ts)?;
                    let variant = variants.iter().find(|v| v.name == *variant)?;
                    Some(subst_type_expr(field_ty(&variant.fields, name)?, &subst))
                };
                // `Box<Point>` parses like `Payment<Pending>`.
                of_variant().or_else(|| of_struct(&format!("{ts}<{variant}>")))
            }
            _ => None,
        }
    }

    /// What a method of `owner`, a type name, returns.
    fn method(
        &self,
        owner: &str,
        method: &str,
        args: &mut dyn FnMut() -> Vec<Option<TypeExpr>>,
    ) -> Option<TypeExpr> {
        self.find_method(owner, method, |sig, subst| {
            Some(subst_type_expr(&self.returned(sig, args)?, subst))
        })
    }

    /// The first answer of `get` for a method of `owner` with this name. The arguments of `owner`
    /// give the types of the second parameter of `get`.
    fn find_method<R>(
        &self,
        owner: &str,
        method: &str,
        mut get: impl FnMut(&Signature, &Subst) -> Option<R>,
    ) -> Option<R> {
        let (base, owner_args) = match parse_generic_inst_str(owner) {
            Some((base, args)) => (base, args),
            None => (owner.to_string(), Vec::new()),
        };
        let owner = TypeExpr::Named(owner.to_string());
        self.methods
            .get(&(base, method.to_string()))?
            .iter()
            .find_map(|m| {
                let mut subst = Subst::new();
                if owner_args.is_empty() {
                    (m.target == owner).then_some(())?;
                } else {
                    unify_type_params(&m.target, &owner, &m.type_params, &mut subst);
                    (subst_type_expr(&m.target, &subst) == subst_type_expr(&owner, &subst))
                        .then_some(())?;
                }
                get(&m.sig, &subst)
            })
    }

    /// What `method` returns for a value of a type parameter. Which trait bounds the parameter
    /// is not known here, and the checker does not compare an impl with its trait, so every
    /// method of this name must agree.
    fn bound_method(&self, type_param: &str, method: &str) -> Option<TypeExpr> {
        let of_self = |ret: &TypeExpr, this: &TypeExpr| {
            subst_type_expr(ret, &Subst::from([("Self".into(), this.clone())]))
        };
        let (ret, others) = self.trait_methods.get(method)?.split_first()?;
        let same_name = self.methods.iter().filter(|((_, name), _)| name == method);
        let impls_agree = same_name
            .flat_map(|(_, impls)| impls)
            .all(|m| of_self(&m.sig.ret, &m.target) == of_self(ret, &m.target));
        (impls_agree && others.iter().all(|other| other == ret))
            .then(|| of_self(ret, &TypeExpr::Named(type_param.into())))
    }

    fn returned(
        &self,
        sig: &Signature,
        args: &mut dyn FnMut() -> Vec<Option<TypeExpr>>,
    ) -> Option<TypeExpr> {
        if sig.type_params.is_empty() {
            return Some(sig.ret.clone());
        }
        let mut subst = self
            .type_args(&sig.type_params, (&sig.params, &sig.ret), &args())
            .ok()?;
        for tp in &sig.type_params {
            subst.entry(tp.clone()).or_insert(TypeExpr::U64);
        }
        Some(subst_type_expr(&sig.ret, &subst))
    }

    /// `callbacks` for a call of `sig` with arguments of types `args`.
    fn callbacks_of(
        &self,
        sig: &Signature,
        owner: &Subst,
        args: &[Option<TypeExpr>],
    ) -> Vec<Option<Takes>> {
        let known = self.type_args(&sig.type_params, (&sig.params, &sig.ret), args);
        let mut known = known.unwrap_or_else(|partial| partial);
        known.extend(owner.clone());
        let closed = |ty: &TypeExpr| {
            (!is_open(ty, &sig.type_params, &known)).then(|| subst_type_expr(ty, &known))
        };
        let callback = |param: &TypeExpr| {
            let (params, _) = param.parse_fn_type()?;
            Some(params.iter().map(closed).collect())
        };
        sig.params.iter().map(callback).collect()
    }

    /// The types that a call with arguments of types `args` gives to `type_params`. A type
    /// parameter that no parameter mentions, or only what a function returns, can get none. `Err`
    /// holds what is known when an argument that decides one of the others has an unknown or a
    /// wrong type.
    pub(crate) fn type_args(
        &self,
        type_params: &[String],
        (params, ret): (&[TypeExpr], &TypeExpr),
        args: &[Option<TypeExpr>],
    ) -> Result<Subst, Subst> {
        let mut subst = Subst::new();
        let mut complete = true;
        let (fns, values): (Vec<_>, Vec<_>) =
            (params.iter().zip(args)).partition(|(param, _)| param.parse_fn_type().is_some());
        for (param, arg) in values {
            let open = |s: &Subst| {
                type_params
                    .iter()
                    .any(|tp| !s.contains_key(tp) && mentions(param, tp))
            };
            if !open(&subst) {
                continue;
            }
            let arg = arg.as_ref().map(|arg| match arg {
                // A value of a generic enum. Its type names the enum, not the variant.
                TypeExpr::Typestate(inst, _) if inst.contains('<') => TypeExpr::Named(inst.clone()),
                // An alias would make `f(x: Id)` and `f(x: u64)` two functions, and would put
                // its predicate on every result of type `T`.
                arg => self.aliases.expand(arg),
            });
            if let Some(arg) = arg {
                unify_type_params(param, &arg, type_params, &mut subst);
            }
            complete &= !open(&subst);
        }
        // The values decide what a closure gets. That decides what it returns.
        for (param, arg) in fns {
            let sig = arg.as_ref().and_then(closure_sig);
            if let (Some((takes, ret)), Some((_, returned))) = (param.parse_fn_type(), sig) {
                let takes = takes.iter().map(|ty| subst_type_expr(ty, &subst));
                let takes = takes.enumerate().map(|(nth, ty)| (closure_param(nth), ty));
                if let Some(returned) = self.at_call(&returned, &takes.collect()) {
                    unify_type_params(&ret, &returned, type_params, &mut subst);
                }
            }
        }
        // Only a function that gives a value back as it is keeps its variant. In another type, or
        // next to a second value of this type, any variant can stand.
        for (tp, ty) in &mut subst {
            let mut uses = params.iter().filter(|param| mentions(param, tp));
            let this = TypeExpr::Named(tp.clone());
            let is_same_value = uses.next() == Some(&this)
                && uses.next().is_none()
                && (*ret == this || !mentions(ret, tp));
            if !is_same_value {
                *ty = self.widened(ty.clone());
            }
        }
        if complete {
            Ok(subst)
        } else {
            Err(subst)
        }
    }

    /// The type `ty` in what a closure returns, for a call that gives it the parameters `params`.
    fn at_call(&self, ty: &TypeExpr, params: &Subst) -> Option<TypeExpr> {
        match pipeline_elem_ty(ty) {
            Some(elem) => Some(pipeline_ty(&self.at_call(&elem, params)?)),
            None => self.settled(&subst_type_expr(ty, params)),
        }
    }

    /// `ty` with the type of each `JOIN` that has no `closure_param` any more.
    fn settled(&self, ty: &TypeExpr) -> Option<TypeExpr> {
        Some(match ty {
            TypeExpr::Secret(owner, inner) => {
                TypeExpr::Secret(owner.clone(), Box::new(self.settled(inner)?))
            }
            TypeExpr::Tainted(inner) => TypeExpr::Tainted(Box::new(self.settled(inner)?)),
            TypeExpr::Named(name) if name.contains(JOIN) => {
                let (base, args) = parse_generic_inst_str(name)?;
                let args: Option<Vec<_>> = args.iter().map(|arg| self.settled(arg)).collect();
                if base == JOIN {
                    return self.join(args?.into_iter().map(Some));
                }
                let args: Vec<_> = args?.iter().map(TypeExpr::display).collect();
                generic_instance(&base, &args.join(","))
            }
            _ => ty.clone(),
        })
    }

    /// The name that `pattern` binds in a `match` on `scrutinee`, and its type.
    pub(crate) fn bound_ty<'p>(
        &self,
        pattern: &'p Pattern,
        scrutinee: &'p Expr,
        outer: &dyn Fn(&str) -> VarTy,
    ) -> Option<(&'p str, Option<TypeExpr>)> {
        self.typer(outer).bound(pattern, scrutinee)
    }

    /// All names that `pattern` binds in a `match` on `scrutinee`, and their types.
    pub(crate) fn pattern_vars<'p>(
        &self,
        pattern: &'p Pattern,
        scrutinee: &'p Expr,
        outer: &dyn Fn(&str) -> VarTy,
    ) -> Vec<(&'p str, Option<TypeExpr>)> {
        let mut typer = self.typer(outer);
        let ty = typer.expr(scrutinee);
        typer.push_pattern_bindings(pattern, ty, scrutinee);
        typer.locals
    }

    /// The enum, if `ty` is the type of one variant. A linear value keeps its state.
    pub(crate) fn widened(&self, ty: TypeExpr) -> TypeExpr {
        let TypeExpr::Typestate(name, variant) = &ty else {
            return ty;
        };
        let inst = TypeExpr::Named(name.clone());
        let TypeExpr::Named(owner) = self.resolve(&inst) else {
            return ty;
        };
        let is_state = !self.linear.contains(base_name(owner))
            && instance(&self.variants, owner)
                .is_some_and(|(variants, _)| variants.iter().any(|v| v.name == *variant));
        match is_state {
            true => inst,
            false => ty,
        }
    }

    /// The type of an `if` or `match` with these branches, which leaves out the ones that never
    /// give a value. A `u64` branch converts to `i64` but not back. The value meets the condition of
    /// an alias only if every branch has that alias.
    fn join(&self, branches: impl IntoIterator<Item = Option<TypeExpr>>) -> Option<TypeExpr> {
        let branches: Vec<_> = branches.into_iter().collect();
        let mut known = branches.iter().flatten();
        if known.any(|ty| is_closure_param(self.resolve(ty))) {
            return Some(open_join(branches.into_iter().collect::<Option<_>>()?));
        }
        let mut joined: Option<TypeExpr> = None;
        let mut all_known = true;
        let mut same = true;
        for branch in branches {
            joined = match (joined, branch) {
                (Some(first), Some(next)) => {
                    same &= first == next;
                    Some(match (self.resolve(&first), self.resolve(&next)) {
                        (TypeExpr::U64 | TypeExpr::I64, TypeExpr::F64) => next,
                        (TypeExpr::U64, TypeExpr::I64) => next,
                        (TypeExpr::Typestate(a, v), TypeExpr::Typestate(b, w))
                            if a == b && v != w =>
                        {
                            TypeExpr::Named(a.clone())
                        }
                        (TypeExpr::Typestate(a, _), TypeExpr::Named(b)) if a == b => next,
                        _ => first,
                    })
                }
                (first, next) => {
                    all_known &= next.is_some();
                    first.or(next)
                }
            };
        }
        // An unknown branch can still widen these.
        let joined = joined.filter(|ty| {
            all_known || !matches!(self.resolve(ty), TypeExpr::U64 | TypeExpr::Typestate(..))
        })?;
        Some(if same && all_known {
            joined
        } else {
            self.aliases.expand(&joined)
        })
    }

    /// The type of a variable without a type of its own, from the type of its first value. A later
    /// value does not have to meet the condition of an alias.
    pub(crate) fn let_ty(&self, mutable: bool, first: TypeExpr) -> TypeExpr {
        if mutable {
            self.without_condition(first)
        } else {
            first
        }
    }

    /// `ty` with the type behind every alias that it names.
    pub(crate) fn expand(&self, ty: &TypeExpr) -> TypeExpr {
        self.aliases.expand(ty)
    }

    /// `ty`, or the type behind it if it is an alias. This leaves the aliases in `Vec<Small>`,
    /// because every element has to meet them.
    pub(crate) fn without_condition(&self, ty: TypeExpr) -> TypeExpr {
        let of_inner = |inner: Box<TypeExpr>| Box::new(self.without_condition(*inner));
        match ty {
            TypeExpr::Secret(owner, inner) => TypeExpr::Secret(owner, of_inner(inner)),
            TypeExpr::Tainted(inner) => TypeExpr::Tainted(of_inner(inner)),
            TypeExpr::Named(name) => {
                let target = self.aliases.target(&name).cloned();
                target.unwrap_or(TypeExpr::Named(name))
            }
            ty => ty,
        }
    }
}

fn mentions(ty: &TypeExpr, type_param: &str) -> bool {
    subst_type_expr(ty, &Subst::from([(type_param.into(), TypeExpr::Unit)])) != *ty
}

fn field_ty<'f>(fields: &'f [FieldDef], name: &str) -> Option<&'f TypeExpr> {
    fields.iter().find(|f| f.name == name).map(|f| &f.ty)
}

/// The definition of the type called `name`, and the arguments that `name` gives to its type
/// parameters.
fn instance<'d, D>(
    defs: &'d BTreeMap<String, (Vec<String>, Vec<D>)>,
    name: &str,
) -> Option<(&'d [D], Subst)> {
    if let Some((_, def)) = defs.get(name) {
        return Some((def, Subst::new()));
    }
    let (base, args) = parse_generic_inst_str(name)?;
    let (type_params, def) = defs.get(&base)?;
    Some((def, type_params.iter().cloned().zip(args).collect()))
}

struct Typer<'a, 'e> {
    types: &'a DeclaredTypes,
    outer: &'a dyn Fn(&str) -> VarTy,
    /// What the expression itself binds, innermost last.
    locals: Vec<(&'e str, Option<TypeExpr>)>,
}

impl<'e> Typer<'_, 'e> {
    fn var(&self, name: &str) -> VarTy {
        match self.locals.iter().rev().find(|(n, _)| *n == name) {
            Some((_, ty)) => Some(ty.clone()),
            None => (self.outer)(name),
        }
    }

    fn expr(&mut self, e: &'e Expr) -> Option<TypeExpr> {
        let types = self.types;
        Some(match e {
            Expr::IntLit(n, _) if *n < 0 => TypeExpr::I64,
            Expr::IntLit(..) => TypeExpr::U64,
            Expr::FloatLit(..) => TypeExpr::F64,
            Expr::BoolLit(..) => TypeExpr::Bool,
            Expr::StrLit(..) => TypeExpr::Str,
            Expr::UnitLit(_) => TypeExpr::Unit,
            Expr::Var(name, _) => self.var(name)??,
            Expr::Hole { .. } => return None,
            Expr::Old(inner, _)
            | Expr::Comptime { expr: inner, .. }
            | Expr::Handle { body: inner, .. } => self.expr(inner)?,
            Expr::Try { expr: inner, .. } => {
                let inner_ty = self.expr(inner)?;
                if is_closure_param(types.resolve(&inner_ty)) {
                    return None;
                }
                match types.classify_try_ty(&inner_ty) {
                    Some(TryKind::Option { ok_ty, .. }) | Some(TryKind::Result { ok_ty, .. }) => {
                        ok_ty
                    }
                    None => inner_ty,
                }
            }
            Expr::Declassify { expr: inner, .. } => self.expr(inner)?.declassified(),
            Expr::Sanitize { expr: inner, .. } => self.expr(inner)?.sanitized(),
            Expr::Unary {
                op: UnaryOp::Not, ..
            } => TypeExpr::Bool,
            Expr::Unary {
                op: UnaryOp::Neg,
                expr: inner,
                ..
            } => match types.resolve(&self.expr(inner)?) {
                TypeExpr::F64 => TypeExpr::F64,
                ty if is_closure_param(ty) => {
                    return types.join([Some(ty.clone()), Some(TypeExpr::I64)]);
                }
                _ => TypeExpr::I64,
            },
            Expr::Binary { op, lhs, rhs, .. } => match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or => TypeExpr::Bool,
                BinOp::Add
                | BinOp::Sub
                | BinOp::Mul
                | BinOp::WrapAdd
                | BinOp::WrapSub
                | BinOp::WrapMul
                | BinOp::Div
                | BinOp::Mod
                | BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor
                | BinOp::Shl
                | BinOp::Shr => {
                    let sides = [self.expr(lhs), self.expr(rhs)];
                    let any = |ty: &TypeExpr| {
                        let mut known = sides.iter().flatten();
                        known.any(|side| types.resolve(side) == ty)
                    };
                    if any(&TypeExpr::F64) {
                        TypeExpr::F64
                    } else if sides.contains(&None) {
                        return None;
                    } else if sides
                        .iter()
                        .flatten()
                        .any(|side| is_closure_param(types.resolve(side)))
                    {
                        return types.join(sides.map(|side| Some(types.resolve(&side?).clone())));
                    } else if any(&TypeExpr::I64) {
                        TypeExpr::I64
                    } else {
                        TypeExpr::U64
                    }
                }
            },
            Expr::FieldAccess {
                expr: base, field, ..
            } => types.member(&self.expr(base)?, field)?,
            Expr::TableIndex { table, .. } if !types.tables.contains(table) => {
                container_elem_ty(&self.var(table)??)?
            }
            Expr::TableIndex { table, .. } => TypeExpr::Named(table.clone()),
            Expr::StructLit { name, fields, .. } => {
                if matches!(name.as_str(), "Tuple2" | "Tuple3" | "Tuple4") && !fields.is_empty() {
                    let elems: Vec<String> = fields
                        .iter()
                        .map(|(_, fe)| match self.expr(fe) {
                            Some(ty) => types.widened(ty).display(),
                            None => TypeExpr::U64.display(),
                        })
                        .collect();
                    TypeExpr::Named(format!("{}<{}>", name, elems.join(",")))
                } else {
                    TypeExpr::Named(name.clone())
                }
            }
            Expr::VariantLit {
                typestate, variant, ..
            } => TypeExpr::Typestate(typestate.clone(), variant.clone()),
            Expr::Call { callee, args, .. } => self.call(callee, args)?,
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => self.method_call(receiver, method, args)?,
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                let rty = self.expr(receiver)?;
                self.method_call_on_ty(rty, method, args)?
            }
            Expr::TierRpc { body, .. } => self.block(body)?,
            Expr::Match {
                scrutinee, arms, ..
            } => self.arms(scrutinee, arms)?,
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => {
                let branches: Vec<_> = [then_blk, else_blk]
                    .into_iter()
                    .filter(|b| !block_always_terminates(b))
                    .map(|b| self.block(b))
                    .collect();
                types.join(branches)?
            }
            Expr::Closure { params, body, .. } => {
                let outer = self.locals.len();
                let param = |(nth, name): (usize, &'e String)| {
                    (name.as_str(), Some(TypeExpr::Named(closure_param(nth))))
                };
                self.locals.extend(params.iter().enumerate().map(param));
                let ret = self.expr(body);
                self.locals.truncate(outer);
                // A variant literal returns the enum, not another generic argument
                // named after the variant (e.g. Option<bool><Some>).
                let ret = match ret? {
                    TypeExpr::Typestate(name, _) if name.contains('<') => name,
                    other => other.display(),
                };
                TypeExpr::Named(format!("__Closure<{},{}>", params.len(), ret))
            }
            Expr::FormatStr { parts, .. } => {
                let tainted = parts.iter().any(|p| match p {
                    FormatPart::Expr(e) => self.expr(e).is_some_and(|ty| ty.is_tainted()),
                    FormatPart::Lit(_) => false,
                });
                if tainted {
                    TypeExpr::Tainted(Box::new(TypeExpr::Str))
                } else {
                    TypeExpr::Str
                }
            }
            Expr::VecLit { elems, .. } => match elems.first() {
                None => TypeExpr::Named("Vec".into()),
                Some(first) => types.literal_ty(&self.expr(first)?),
            },
        })
    }

    fn call(&mut self, callee: &str, args: &'e [CallArg]) -> Option<TypeExpr> {
        match (callee, args) {
            ("secret", [arg]) => {
                let inner = Box::new(self.expr(&arg.expr)?);
                return Some(TypeExpr::Secret("owner".into(), inner));
            }
            ("taint", [arg]) => {
                return Some(TypeExpr::Tainted(Box::new(self.expr(&arg.expr)?)));
            }
            ("assert", [_]) | ("assert_eq", [_, _]) => return Some(TypeExpr::Unit),
            _ => {}
        }
        self.returned(callee, |typer| typer.arg_tys(args))
    }

    /// What `callee` returns for arguments of these types.
    fn returned(
        &mut self,
        callee: &str,
        args: impl Fn(&mut Self) -> Vec<Option<TypeExpr>>,
    ) -> Option<TypeExpr> {
        let types = self.types;
        let var = self.var(callee);
        if hides_fn(&var) {
            let (_, ret) = closure_sig(&var??)?;
            let mut params = Subst::new();
            for (nth, arg) in args(self).into_iter().enumerate() {
                let param = closure_param(nth);
                match arg {
                    Some(arg) => drop(params.insert(param, arg)),
                    None if mentions(&ret, &param) => return None,
                    None => {}
                }
            }
            return Some(match container_elem_ty(&ret).filter(is_closure_param) {
                Some(elem) => types.literal_ty(&types.at_call(&elem, &params)?),
                None => types.at_call(&ret, &params)?,
            });
        }
        if let Some(sig) = types.fns.get(callee) {
            return types.returned(sig, &mut || args(self));
        }
        if let Some(f) = types.extern_fn(callee) {
            return Some(match &f.ret_ty {
                TypeExpr::Unit => TypeExpr::Unit,
                ret => TypeExpr::Tainted(Box::new(ret.clone())),
            });
        }
        matches!(callee, "abs" | "labs").then_some(TypeExpr::I64)
    }

    fn callbacks(&mut self, call: &'e Expr) -> Option<Vec<Option<Takes>>> {
        let types = self.types;
        let (receiver, method, args) = match call {
            Expr::Call { callee, args, .. } => {
                let sig = types.fns.get(callee)?;
                if hides_fn(&self.var(callee)) {
                    return None;
                }
                let args = self.arg_tys(args);
                return Some(types.callbacks_of(sig, &Subst::new(), &args));
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => (self.var(receiver)??, method, args),
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => (self.expr(receiver)?, method, args),
            _ => return None,
        };
        let receiver = types.resolve(&receiver).clone();
        if let Some(elem) = pipeline_elem_ty(&receiver).filter(|_| is_pipeline_method(method)) {
            return Some(match args.as_slice() {
                [_] => vec![Some(vec![Some(elem)])],
                [_, _] => {
                    let acc = self.pipeline_method(elem.clone(), method, args);
                    vec![None, Some(vec![acc, Some(elem)])]
                }
                _ => Vec::new(),
            });
        }
        let arg_tys = self.arg_tys(args);
        let of_owner = |owner: &str| {
            types.find_method(owner, method, |sig, subst| {
                Some(types.callbacks_of(sig, subst, &arg_tys))
            })
        };
        match &receiver {
            TypeExpr::Named(owner) => of_owner(owner),
            TypeExpr::Typestate(owner, arg) => {
                of_owner(owner).or_else(|| of_owner(&format!("{owner}<{arg}>")))
            }
            _ => None,
        }
    }

    fn arg_tys(&mut self, args: &'e [CallArg]) -> Vec<Option<TypeExpr>> {
        args.iter().map(|a| self.expr(&a.expr)).collect()
    }

    fn method_call_on_ty(
        &mut self,
        ty: TypeExpr,
        method: &str,
        args: &'e [CallArg],
    ) -> Option<TypeExpr> {
        let types = self.types;
        if let Some(elem) = pipeline_elem_ty(types.resolve(&ty)) {
            if is_pipeline_method(method) {
                return self.pipeline_method(elem, method, args);
            }
        }
        match types.resolve(&ty) {
            TypeExpr::Str => container_method_ty("str", method),
            TypeExpr::Named(owner) => lowered_method_ty(owner, method)
                .or_else(|| types.method(owner, method, &mut || self.arg_tys(args)))
                .or_else(|| types.bound_method(owner, method)),
            TypeExpr::Typestate(owner, arg) => types
                .method(owner, method, &mut || self.arg_tys(args))
                .or_else(|| {
                    let owner = format!("{owner}<{arg}>");
                    types.method(&owner, method, &mut || self.arg_tys(args))
                }),
            _ => None,
        }
    }

    fn pipeline_method(
        &mut self,
        elem: TypeExpr,
        method: &str,
        args: &'e [CallArg],
    ) -> Option<TypeExpr> {
        match (method, args) {
            ("map", [f]) => {
                let ret = self.returned_by(&f.expr, [elem]);
                Some(pipeline_ty(&ret.unwrap_or(TypeExpr::U64)))
            }
            ("filter" | "collect", _) => Some(pipeline_ty(&elem)),
            ("sum", _) => Some(elem),
            ("count", _) => Some(TypeExpr::U64),
            ("any" | "all", _) => Some(TypeExpr::Bool),
            ("find", _) => Some(TypeExpr::I64),
            ("fold", [init, f]) => {
                let init = self.expr(&init.expr)?;
                let init = self.types.resolve(&init).clone();
                let returned = |acc: &TypeExpr| {
                    let ret = self.returned_by(&f.expr, [acc.clone(), elem.clone()]);
                    ret.unwrap_or_else(|| acc.clone())
                };
                Some(fold_ty(init, returned).unwrap_or(TypeExpr::U64))
            }
            _ => None,
        }
    }

    /// The resolved type that the closure `f` returns for parameters of types `params`.
    fn returned_by<const N: usize>(
        &mut self,
        f: &'e Expr,
        params: [TypeExpr; N],
    ) -> Option<TypeExpr> {
        let params = params.map(Some);
        let ret = match f {
            Expr::Closure {
                params: names,
                body,
                ..
            } => {
                let outer = self.locals.len();
                let typed = names.iter().map(String::as_str).zip(params);
                self.locals.extend(typed);
                let ret = self.expr(body);
                self.locals.truncate(outer);
                ret?
            }
            Expr::Var(name, _) => self.returned(name, |_| params.to_vec())?,
            _ => return None,
        };
        Some(self.types.resolve(&ret).clone())
    }

    fn method_call(
        &mut self,
        receiver: &str,
        method: &str,
        args: &'e [CallArg],
    ) -> Option<TypeExpr> {
        let types = self.types;
        if let ("Range", "new", [start, end]) = (receiver, method, args) {
            let mut bound = |arg: &'e CallArg| {
                let ty = self.expr(&arg.expr).unwrap_or(TypeExpr::U64);
                types.resolve(&ty).clone()
            };
            let bounds = [bound(start), bound(end)];
            return Some(pipeline_ty(&match bounds.iter().any(is_closure_param) {
                true => types.join(bounds.map(Some))?,
                false => range_var_ty(&bounds[0], &bounds[1]),
            }));
        }
        if let Some(ty) = builtin_method_ty(receiver, method) {
            return Some(ty);
        }
        if let Some(ty) = self.var(receiver) {
            return self.method_call_on_ty(ty?, method, args);
        }
        if let Some(ty) = types.method(receiver, method, &mut || self.arg_tys(args)) {
            return Some(ty);
        }
        if types.effects.contains_key(receiver) {
            return Some(types.effect_op(receiver, method)?.ret_ty.clone());
        }
        if types.tables.contains(receiver) {
            return table_method_ty(receiver, method);
        }
        // `Vec<Point>.new()` / `Map<u64, i64>.with_capacity(n)`
        let is_container = container_method_ty(receiver, "len").is_some();
        let has_capacity = receiver.starts_with("Vec<") || receiver.starts_with("Map<");
        ((method == "new" || (method == "with_capacity" && has_capacity)) && is_container)
            .then(|| subst_type_expr(&TypeExpr::Named(receiver.into()), &Subst::new()))
    }

    fn arms(&mut self, scrutinee: &'e Expr, arms: &'e [MatchArm]) -> Option<TypeExpr> {
        let mut branches = Vec::new();
        for arm in arms.iter().filter(|a| !expr_always_terminates(&a.body)) {
            let outer = self.locals.len();
            let sty = self.expr(scrutinee);
            self.push_pattern_bindings(&arm.pattern, sty, scrutinee);
            branches.push(self.expr(&arm.body));
            self.locals.truncate(outer);
        }
        self.types.join(branches)
    }

    fn push_pattern_bindings(
        &mut self,
        pattern: &'e Pattern,
        pat_ty: Option<TypeExpr>,
        scrutinee: &'e Expr,
    ) {
        match pattern {
            Pattern::Tuple(pats) => {
                for (i, sub) in pats.iter().enumerate() {
                    let elem_ty = pat_ty
                        .as_ref()
                        .and_then(|t| self.types.member(t, &format!("_{i}")));
                    self.push_pattern_bindings(sub, elem_ty, scrutinee);
                }
            }
            Pattern::Or(pats) => {
                for sub in pats {
                    self.push_pattern_bindings(sub, pat_ty.clone(), scrutinee);
                }
            }
            Pattern::Bind(name) => self.locals.push((name, pat_ty)),
            _ => {
                if let Some(bound) = self.bound(pattern, scrutinee) {
                    self.locals.push(bound);
                }
            }
        }
    }

    fn bound(
        &mut self,
        pattern: &'e Pattern,
        scrutinee: &'e Expr,
    ) -> Option<(&'e str, Option<TypeExpr>)> {
        match pattern {
            Pattern::Bind(name) => Some((name, self.expr(scrutinee))),
            Pattern::Variant {
                typestate,
                variant,
                bind: Some(name),
            } => {
                let ty = TypeExpr::Typestate(typestate.clone(), variant.clone());
                Some((name, Some(ty)))
            }
            Pattern::Variant { bind: None, .. }
            | Pattern::Wildcard
            | Pattern::Int(_)
            | Pattern::Range { .. }
            | Pattern::Bool(_)
            | Pattern::Str(_)
            | Pattern::Tuple(_)
            | Pattern::Or(_) => None,
        }
    }

    /// The type of a block that is a branch. One that leaves the function gives no value.
    fn branch(&mut self, b: &'e Block) -> Option<TypeExpr> {
        (!block_always_terminates(b)).then(|| self.block(b))?
    }

    fn block(&mut self, b: &'e Block) -> Option<TypeExpr> {
        let Some(tail) = &b.tail else {
            return Some(TypeExpr::Unit);
        };
        let outer = self.locals.len();
        for stmt in &b.stmts {
            if let Stmt::Let {
                mutable,
                name,
                ty,
                value,
                ..
            } = stmt
            {
                let ty = ty.clone().or_else(|| {
                    let first = self.expr(value)?;
                    Some(self.types.let_ty(*mutable, first))
                });
                self.locals.push((name, ty));
            }
        }
        let ty = self.expr(tail);
        self.locals.truncate(outer);
        ty
    }
}

/// What a method of a built-in module such as `Str` returns, or `None` if there is no such
/// module.
pub(crate) fn builtin_method_ty(module: &str, method: &str) -> Option<TypeExpr> {
    let named = |name: &str| TypeExpr::Named(name.into());
    let tainted_str = || TypeExpr::Tainted(Box::new(TypeExpr::Str));
    Some(match (module, method) {
        ("U64", "from_bits") => TypeExpr::U64,
        ("I64", "from_bits") => TypeExpr::I64,
        ("Clock" | "Rand" | "Time" | "AuditLog" | "Arena" | "Mem", _) => TypeExpr::U64,
        ("Console" | "Task", _) => TypeExpr::Unit,
        ("Net", "send") => TypeExpr::Unit,
        ("Net", "http_get" | "http_post") => tainted_str(),
        ("Net", _) => TypeExpr::U64,
        ("Str", "eq_slice" | "slice_eq" | "eq" | "contains" | "starts_with" | "ends_with") => {
            TypeExpr::Bool
        }
        ("Str", "concat" | "slice" | "trim" | "replace" | "join" | "to_lower" | "to_upper") => {
            TypeExpr::Str
        }
        ("Str", "split") => named("Vec<str>"),
        ("Str", "find_byte") => TypeExpr::I64,
        ("Str", _) => TypeExpr::U64,
        ("Fs", "read_text") => tainted_str(),
        ("Fs", "write_text") => TypeExpr::Bool,
        ("Fs", _) => TypeExpr::Unit,
        ("Io", "argc" | "check_z3_buf") => TypeExpr::U64,
        ("Io", "arg" | "env" | "read_file" | "read_sibling") => TypeExpr::Str,
        ("Io", _) => TypeExpr::Unit,
        ("Out", "len") => TypeExpr::U64,
        ("Out", "snapshot") => TypeExpr::Str,
        ("Out", "write_file" | "write_exec_file") => TypeExpr::Bool,
        ("Out", _) => TypeExpr::Unit,
        (
            "Gpu",
            "matmul_f32"
            | "matmul_f16"
            | "matmul_f16_relu"
            | "matmul_f16_gelu"
            | "rmsnorm"
            | "mlp_f16"
            | "softmax"
            | "flash_attention_f16"
            | "transformer_block_f16"
            | "gemv_q4_f16",
        ) => TypeExpr::F64,
        ("Gpu", _) => TypeExpr::U64,
        ("Vec", "new_f64" | "with_capacity_f64") => named("Vec<f64>"),
        ("Vec", "new_str" | "with_capacity_str") => named("Vec<str>"),
        ("Vec", "new_u8" | "with_capacity_u8") => named("Vec<u8>"),
        ("Vec", "new_f32" | "with_capacity_f32") => named("Vec<f32>"),
        ("Vec", _) => named("Vec"),
        ("Map", "new_str" | "with_capacity_str") | ("StrMap", _) => named("Map<str,u64>"),
        ("Map", _) => named("Map"),
        ("Channel", _) => named("Channel"),
        ("Tensor", _) => named("Tensor"),
        ("StrBuf", _) => named("StrBuf"),
        _ => return None,
    })
}

/// A specification view is a projection on a named container. Never give the
/// intermediate view a first-class type or a runtime representation.
pub(crate) fn view_receiver<'a>(
    receiver: &'a Expr,
    method: &str,
    args: &[CallArg],
) -> Option<&'a str> {
    let Expr::MethodCall {
        receiver: name,
        method: view,
        args: view_args,
        ..
    } = receiver
    else {
        return None;
    };
    (view == "view"
        && view_args.is_empty()
        && matches!((method, args), ("len", []) | ("get" | "has", [_])))
    .then_some(name)
}

pub(crate) fn view_projection_ty(ty: &TypeExpr, method: &str) -> Option<TypeExpr> {
    let TypeExpr::Named(name) = ty else {
        return None;
    };
    if !matches!(name.as_str(), "Vec" | "Vec<u8>") && tracked_map_val_ty(name).is_none() {
        return None;
    }
    container_method_ty(name, method)
}

pub(crate) fn tracked_map_val_ty(name: &str) -> Option<TypeExpr> {
    let (kty, vty) = parse_map_kv_tys(name)?;
    if kty == TypeExpr::U64 && matches!(vty, TypeExpr::U64 | TypeExpr::I64) {
        Some(vty)
    } else {
        None
    }
}

/// What a method of a value of the built-in type `container` returns, or `None` if it has no
/// such method.
pub(crate) fn container_method_ty(container: &str, method: &str) -> Option<TypeExpr> {
    let named = |name: &str| TypeExpr::Named(name.into());
    if container == "str" && method == "len" {
        return builtin_method_ty("Str", method);
    }
    if container == "StrBuf" {
        return Some(match method {
            "push_str" | "push_slice" | "push_byte" | "push_u64" | "clear" => TypeExpr::Unit,
            "len" => TypeExpr::U64,
            "as_str" => TypeExpr::Str,
            _ => return None,
        });
    }
    if container == "Tensor" {
        return Some(match method {
            "rows" | "cols" | "argmax" => TypeExpr::U64,
            "save_gguf" => TypeExpr::Bool,
            "get" | "sum" | "mse_loss" => TypeExpr::F64,
            "set" | "sgd_step" => TypeExpr::Unit,
            "add" | "matmul" | "gelu" | "softmax" | "rmsnorm" | "backward_mse"
            | "linear_backward_w" | "quantize_q4" | "matmul_q4" | "transpose" | "silu" | "rope" => {
                named("Tensor")
            }
            _ => return None,
        });
    }
    if let Some(elem) = vec_elem_ty(container) {
        return Some(match (container, method) {
            (_, "push" | "set" | "reserve") => TypeExpr::Unit,
            (_, "get") => elem,
            (_, "len") => TypeExpr::U64,
            ("Vec<str>", "sort" | "reverse" | "clear") => TypeExpr::Unit,
            ("Vec<str>", "contains") => TypeExpr::Bool,
            ("Vec<str>", "slice") => named("Vec<str>"),
            ("Vec<str>", _) => return None,
            ("Vec" | "Vec<f64>" | "Vec<u8>" | "Vec<f32>", "bytes") => TypeExpr::U64,
            ("Vec" | "Vec<f64>", "sort" | "reverse" | "clear") => TypeExpr::Unit,
            ("Vec" | "Vec<f64>", "contains") => TypeExpr::Bool,
            ("Vec<f64>", "slice") => named("Vec<f64>"),
            ("Vec<f64>", "sum") => TypeExpr::F64,
            ("Vec<f32>", "pop" | "sum") => TypeExpr::F64,
            ("Vec<u8>", "pop" | "sum") => TypeExpr::U64,
            ("Vec", "pop" | "sum" | "fold" | "count") => TypeExpr::U64,
            ("Vec", "any" | "all") => TypeExpr::Bool,
            ("Vec", "find") => TypeExpr::I64,
            ("Vec", "map" | "filter" | "collect" | "slice") => named("Vec"),
            _ => return None,
        });
    }
    if let Some((key, value)) = parse_map_kv_tys(container) {
        return Some(match method {
            "set" | "reserve" | "clear" => TypeExpr::Unit,
            "get" | "get_or" => value,
            "len" => TypeExpr::U64,
            "has" | "remove" => TypeExpr::Bool,
            "keys" => map_elem_vec_ty(&key),
            "values" => map_elem_vec_ty(&value),
            _ => return None,
        });
    }
    let elem = parse_channel_elem_ty(container)?;
    Some(match method {
        "send" => TypeExpr::Unit,
        "recv" => elem,
        "len" => TypeExpr::U64,
        _ => return None,
    })
}

/// What a method of a value of the built-in type `container` returns in a program that the
/// compiler changed. The methods that only the compiler may call are here, and not in
/// `container_method_ty`, so the checker knows none of them.
pub(crate) fn lowered_method_ty(container: &str, method: &str) -> Option<TypeExpr> {
    match method {
        "get_unchecked" => vec_elem_ty(container),
        "set_unchecked" => vec_elem_ty(container).map(|_| TypeExpr::Unit),
        "__drop" | "__retain" => Some(TypeExpr::Unit),
        _ => container_method_ty(container, method),
    }
}

pub(crate) fn table_method_ty(table: &str, method: &str) -> Option<TypeExpr> {
    Some(match method {
        "insert" => TypeExpr::Key(table.into()),
        "len" | "sum" | "map_reduce_sum_gpu" => TypeExpr::U64,
        "clear" | "reserve" | "fill_seq" | "add_all" | "map_gpu" | "gpu_apply" | "gpu_apply2" => {
            TypeExpr::Unit
        }
        _ => return None,
    })
}

pub(crate) fn map_elem_vec_ty(ty: &TypeExpr) -> TypeExpr {
    match ty {
        TypeExpr::F64 => TypeExpr::Named("Vec<f64>".into()),
        TypeExpr::Str => TypeExpr::Named("Vec<str>".into()),
        _ => TypeExpr::Named("Vec".into()),
    }
}

pub(crate) fn vec_elem_ty(container: &str) -> Option<TypeExpr> {
    if container == "Vec" {
        return Some(TypeExpr::U64);
    }
    let elem = container.strip_prefix("Vec<")?.strip_suffix('>')?;
    Some(match elem {
        "u8" => TypeExpr::U64,
        "f32" => TypeExpr::F64,
        _ => TypeExpr::parse(elem),
    })
}

/// Which argument of `method` a vector keeps, or compares with its elements.
pub(crate) fn vec_elem_arg(method: &str) -> Option<usize> {
    match method {
        "push" | "contains" => Some(0),
        "set" | "set_unchecked" => Some(1),
        _ => None,
    }
}

/// Whether a vector of `elem` takes a value of the other type `found`, which every engine converts
/// in the same way.
pub(crate) fn converts_to_elem(found: &TypeExpr, elem: &TypeExpr) -> bool {
    match elem {
        TypeExpr::U64 => matches!(found, TypeExpr::I64 | TypeExpr::Bool | TypeExpr::Key(_)),
        TypeExpr::I64 => matches!(found, TypeExpr::U64),
        TypeExpr::F64 => matches!(found, TypeExpr::U64 | TypeExpr::I64),
        _ => false,
    }
}

/// Whether a literal or a pipeline can put a value of type `found` into a vector of words, as in
/// `[[1, 2], [3]].len()`. The program cannot use such an element, but it counts.
pub(crate) fn only_counts(found: &TypeExpr) -> bool {
    match found {
        TypeExpr::Unit => true,
        TypeExpr::Named(n) => n == "Tensor" || container_method_ty(n, "len").is_some(),
        _ => false,
    }
}

/// What is wrong when a value `found` goes into a vector of type `vec`.
pub(crate) fn wrong_elem(vec: &str, found: &str) -> String {
    let elem = vec.strip_prefix("Vec<").and_then(|v| v.strip_suffix('>'));
    let elem = elem.unwrap_or("u64");
    format!("a `{vec}` holds {elem}, found {found}")
}

/// `wrong_elem` for the engines. They see the types of what a closure gets and returns, which the
/// checker does not know.
pub(crate) fn wrong_elem_in_closure(vec: &str, found: &str) -> String {
    let wrong = wrong_elem(vec, found);
    format!("{wrong}; make a vector for the type of the value, as `Vec<str>.new()` for strings")
}

/// The type of `x[i]` for an `x` of type `container`.
pub(super) fn container_elem_ty(container: &TypeExpr) -> Option<TypeExpr> {
    // The text of a union can start and end like a container, too.
    let TypeExpr::Named(name) = container else {
        return None;
    };
    vec_elem_ty(name).or_else(|| Some(parse_map_kv_tys(name)?.1))
}
