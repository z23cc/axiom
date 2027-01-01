//! Static type of an expression, for the passes that need one while the checker is not running.
//!
//! It follows `Checker::check_expr` but reports nothing. `None` means that the type is not
//! known. A pass must not read that as `u64`: an `i64` typed as `u64` still compiles, and then
//! divides, compares and shifts as unsigned.

use super::check::{parse_channel_elem_ty, parse_dropped_elem_ty, parse_map_kv_tys};
use crate::ast::*;
use crate::opt::generic_fns::{Env, lookup};
use crate::opt::generic_types::{
    Aliases, generic_instance, parse_generic_inst_str, subst_type_expr, unify_type_params,
};
use crate::opt::scoped::ScopedWalk;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

mod labels;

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
        return ty.fn_signature();
    };
    let sig = name.strip_prefix("__Closure<")?;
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

/// Native storage for an aggregate, in words. A scalar is already a word.
/// The prover and SSA must agree about how much space a reservation needs.
pub(crate) fn packet_words<'a>(
    mut ty: &TypeExpr,
    structure: &impl Fn(&str) -> Option<&'a StructDef>,
    enumeration: &impl Fn(&str) -> Option<&'a TypestateDef>,
) -> Option<usize> {
    while let TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) = ty {
        ty = inner;
    }
    let (TypeExpr::Named(name) | TypeExpr::Typestate(name, _)) = ty else {
        return None;
    };
    let words = |fields: &[FieldDef]| -> usize {
        fields
            .iter()
            .map(|f| packet_words(&f.ty, structure, enumeration).unwrap_or(1))
            .sum()
    };
    if let Some(def) = structure(name) {
        return Some(words(&def.fields));
    }
    // LLVM keeps a payload word also in an enum without fields.
    let def = enumeration(name)?;
    let payload = def.variants.iter().map(|v| words(&v.fields)).max();
    Some(1 + payload.unwrap_or(0).max(1))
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

/// These elements have a full integer lane and need no destructor.
pub(crate) fn word_elem(ty: &TypeExpr) -> bool {
    matches!(
        ty,
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool | TypeExpr::Key(_)
    )
}

/// Packed vectors widen on load, but do not have the layout of a word vector.
pub(crate) fn word_vec_elem(name: &str) -> Option<TypeExpr> {
    if name == "Vec<u8>" {
        return None;
    }
    vec_elem_ty(name).filter(word_elem)
}

/// A pipeline materializes into a vector of its output type. Other values
/// can still flow between stages of a loop. Unit occupies a zero word.
pub(crate) fn pipeline_ty(elem: &TypeExpr) -> TypeExpr {
    match elem {
        TypeExpr::Unit => TypeExpr::Named("Vec".into()),
        elem if word_elem(elem) => map_elem_vec_ty(elem),
        elem => TypeExpr::Named(format!("{PIPELINE}{}", elem.display())),
    }
}

pub(crate) fn pipeline_elem_ty(ty: &TypeExpr) -> Option<TypeExpr> {
    let TypeExpr::Named(n) = ty else { return None };
    n.strip_prefix(PIPELINE)
        .map(TypeExpr::parse)
        .or_else(|| word_vec_elem(n))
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

/// Tells the type of the argument with this number, or what it returns if it is a callback that
/// gets values of these types.
type ArgTys<'f> = dyn FnMut(usize, Option<Vec<TypeExpr>>) -> Option<TypeExpr> + 'f;

/// The types of the values that a callback gets if its parameters have the types `takes`.
pub(crate) fn callback_gets(takes: &[TypeExpr], known: &Subst) -> Vec<TypeExpr> {
    let gets = takes.iter().map(|ty| loaded_ty(subst_type_expr(ty, known)));
    gets.collect()
}

/// Whether `ty` has one of the `type_params` that are not `known`.
pub(crate) fn is_open(ty: &TypeExpr, type_params: &[String], known: &Subst) -> bool {
    let unknown = type_params.iter().filter(|tp| !known.contains_key(*tp));
    let blank: Subst = unknown.map(|tp| (tp.clone(), TypeExpr::Unit)).collect();
    !blank.is_empty() && subst_type_expr(ty, &blank) != *ty
}

/// Which of the parameters `left` of a call can decide the next of its `type_params`. The values
/// decide what a callback gets, and that decides what it returns, also for a callback before it. A
/// callback that gets a value of a type which nothing decides gets `u64`, and `known` says so.
pub(crate) fn next_param(left: &[&TypeExpr], type_params: &[String], known: &mut Subst) -> usize {
    if type_params.is_empty() {
        return 0;
    }
    let gets = |param: &TypeExpr| param.fn_signature().map_or(Vec::new(), |(takes, _)| takes);
    let is_fn = |param: &&TypeExpr| matches!(param, TypeExpr::Fn { .. });
    let is_ready =
        |param: &&TypeExpr| !(gets(param).iter()).any(|ty| is_open(ty, type_params, known));
    let next = left.iter().position(|param| !is_fn(param));
    if let Some(next) = next.or_else(|| left.iter().position(is_ready)) {
        return next;
    }
    for tp in type_params {
        let this = std::slice::from_ref(tp);
        if gets(left[0]).iter().any(|ty| is_open(ty, this, known)) {
            known.insert(tp.clone(), TypeExpr::U64);
        }
    }
    0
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

    fn with(&self, subst: &Subst) -> Self {
        let params = self.params.iter().map(|ty| subst_type_expr(ty, subst));
        Signature {
            type_params: self.type_params.clone(),
            params: params.collect(),
            ret: subst_type_expr(&self.ret, subst),
        }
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
    /// What runs when a value goes out of scope, by the name of its type without its arguments.
    drops: BTreeMap<String, Vec<String>>,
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
                if im.trait_name == "Drop" {
                    let uses = im.methods.iter().flat_map(|f| f.uses.iter().cloned());
                    self.drops.entry(base.clone()).or_default().extend(uses);
                }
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

    pub(crate) fn has_drop_effects(&self) -> bool {
        self.drops.values().any(|uses| !uses.is_empty())
    }

    /// What drops of values of type `ty` do.
    pub(crate) fn drop_effects(&self, ty: &TypeExpr) -> BTreeSet<String> {
        let mut effects = BTreeSet::new();
        self.each_owned_type(ty, |_, uses| {
            if let Some(uses) = uses {
                effects.extend(uses.iter().cloned());
            }
        });
        effects
    }

    /// Whether the end of a value of type `ty` can run a `drop` of the program, also one of an
    /// element in a container. Even a destructor with no declared effects may release a borrowed
    /// resource.
    pub(crate) fn has_custom_drop(&self, ty: &TypeExpr) -> bool {
        let mut found = false;
        self.each_owned_type(ty, |_, uses| found |= uses.is_some());
        found
    }

    /// Whether a value of type `ty` has a part with a `drop` of the program outside of its
    /// containers. Such a value has one owner. A container counts its owners, whatever is in it.
    pub(crate) fn has_custom_drop_outside_containers(&self, ty: &TypeExpr) -> bool {
        self.has_part(ty, &|part| match part {
            TypeExpr::Named(name) | TypeExpr::Typestate(name, _) => {
                self.drops.contains_key(base_name(name))
            }
            _ => false,
        })
    }

    /// Visit the named parts of a value, including elements of nested containers.
    /// Only types with a user destructor have a list of effects, possibly empty.
    pub(crate) fn each_owned_type(
        &self,
        ty: &TypeExpr,
        mut visit: impl FnMut(&str, Option<&[String]>),
    ) {
        let (mut types, mut seen) = (vec![ty.clone()], BTreeSet::new());
        while let Some(ty) = types.pop() {
            if !seen.insert(ty.display()) {
                continue;
            }
            let parts = RefCell::new(Vec::new());
            self.has_part(&ty, &|part| {
                if let TypeExpr::Named(name) | TypeExpr::Typestate(name, _) = part {
                    parts.borrow_mut().push(name.clone());
                }
                false
            });
            for name in parts.into_inner() {
                visit(&name, self.drops.get(base_name(&name)).map(Vec::as_slice));
                types.extend(parse_dropped_elem_ty(&name));
            }
        }
    }

    pub(crate) fn extern_fn(&self, name: &str) -> Option<&ExternFnDef> {
        self.externs.get(name)
    }

    pub(crate) fn is_fn_type_param(&self, callee: &str, ty: &TypeExpr) -> bool {
        matches!(ty, TypeExpr::Named(name)
            if self.fns.get(callee).is_some_and(|sig| sig.type_params.contains(name)))
    }

    /// The type of the parameter that takes argument `nth` of a call of `callee`, a function or a
    /// variable that holds one.
    pub(crate) fn param_ty(
        &self,
        callee: &str,
        nth: usize,
        outer: &dyn Fn(&str) -> VarTy,
    ) -> Option<TypeExpr> {
        let var = outer(callee);
        if hides_fn(&var) {
            return self.resolve(&var??).fn_signature()?.0.into_iter().nth(nth);
        }
        self.fns.get(callee)?.params.get(nth).cloned()
    }

    /// The type of the parameter that takes argument `nth` of `method`, which `owner` has. An effect
    /// is the owner of its operations, and a table of its methods.
    pub(crate) fn method_param(
        &self,
        owner: &TypeExpr,
        method: &str,
        nth: usize,
    ) -> Option<TypeExpr> {
        let name = match self.resolve(owner) {
            TypeExpr::Named(name) => name,
            TypeExpr::Typestate(name, arg) => {
                let sig = self.method_sig(name, method);
                let sig = sig.or_else(|| self.method_sig(&format!("{name}<{arg}>"), method));
                return sig?.params.into_iter().nth(nth);
            }
            _ => return None,
        };
        if let Some(elem) = vec_elem_ty(name) {
            return (vec_elem_arg(method) == Some(nth)).then_some(elem);
        }
        if let Some((_, value)) = parse_map_kv_tys(name) {
            return matches!((method, nth), ("set" | "get_or", 1)).then_some(value);
        }
        if let Some(message) = parse_channel_elem_ty(name) {
            return ((method, nth) == ("send", 0)).then_some(message);
        }
        if let Some(op) = self.effect_op(name, method) {
            return Some(op.params.get(nth)?.ty.clone());
        }
        if self.tables.contains(name) && method == "insert" {
            return Some(self.fields.get(name)?.1.get(nth)?.ty.clone());
        }
        self.method_sig(name, method)?.params.into_iter().nth(nth)
    }

    /// The type of the place that `target` names.
    pub(crate) fn target_ty(
        &self,
        target: &LValue,
        outer: &dyn Fn(&str) -> VarTy,
    ) -> Option<TypeExpr> {
        match target {
            LValue::Var(name, _) => outer(name)?,
            LValue::Field { base, field, .. } => self.member(&outer(base)??, field),
            LValue::TableField { table, field, .. } => self.field(table, field).cloned(),
            LValue::Index { base, .. } => container_elem_ty(self.resolve(&outer(base)??)),
        }
    }

    /// What each argument of `call` gets, if it is a function.
    pub(crate) fn callbacks(
        &self,
        call: &Expr,
        outer: &dyn Fn(&str) -> VarTy,
    ) -> Vec<Option<Takes>> {
        self.typer(outer).callbacks(call).unwrap_or_default()
    }

    pub(crate) fn is_effect(&self, name: &str) -> bool {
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

    /// The representation type behind aliases and security wrappers. Its type arguments keep the
    /// names that the program gives them, which can have a condition.
    pub(crate) fn resolve<'t>(&'t self, mut ty: &'t TypeExpr) -> &'t TypeExpr {
        // This ends, because `Aliases` leaves out the ones on a cycle.
        loop {
            ty = match ty {
                TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => inner,
                TypeExpr::Named(n) => match self.aliases.declared(n) {
                    Some(target) => target,
                    None => return ty,
                },
                _ => return ty,
            };
        }
    }

    pub(crate) fn owns_vector_rows(&self, ty: &TypeExpr) -> bool {
        let TypeExpr::Named(name) = self.resolve(ty) else {
            return false;
        };
        vec_elem_ty(name).is_some_and(|elem| {
            matches!(self.resolve(&elem), TypeExpr::Named(n) if crate::opt::drop_pass::is_container(n))
        })
    }

    /// Whether `ty` is a container that `clone` can copy: no element or value owns something itself.
    pub(crate) fn can_clone(&self, ty: &TypeExpr) -> bool {
        let TypeExpr::Named(name) = self.resolve(ty) else {
            return false;
        };
        if !matches!(base_name(name), "Vec" | "Map" | "StrBuf") {
            return false;
        }
        let part = vec_elem_ty(name).or_else(|| parse_map_kv_tys(name).map(|(_, value)| value));
        let owns = |part: &TypeExpr| matches!(self.resolve(part), TypeExpr::Named(n) if crate::opt::drop_pass::is_container(n));
        part.is_none_or(|part| {
            !self.has_part(&part, &owns) && !self.has_custom_drop_outside_containers(&part)
        })
    }

    /// `ty` without the name of any alias, also in its type arguments.
    pub(crate) fn without_aliases(&self, ty: &TypeExpr) -> TypeExpr {
        self.aliases.expand(ty)
    }

    /// Whether `let b = a` makes `b` and `a` two names of one container, and not two values.
    pub(crate) fn is_container(&self, ty: &TypeExpr) -> bool {
        matches!(self.resolve(ty), TypeExpr::Named(name) if {
            let name = base_name(name);
            !self.fields.contains_key(name) && !self.variants.contains_key(name)
        })
    }

    /// The vector a literal is written into, preserving any condition on the element.
    pub(crate) fn expected_vector<'t>(
        &'t self,
        mut place: &'t TypeExpr,
    ) -> Option<(&'t str, TypeExpr)> {
        loop {
            match place {
                TypeExpr::Tainted(inner) => place = inner,
                TypeExpr::Named(name) => match self.aliases.declared(name) {
                    Some(target) => place = target,
                    None => return Some((name, vec_elem_ty(name)?)),
                },
                _ => return None,
            }
        }
    }

    /// Only record concrete element representations. Generic arguments may still change.
    pub(crate) fn type_vector_literal(
        &self,
        ty: &mut Option<TypeExpr>,
        place: &TypeExpr,
    ) -> Option<TypeExpr> {
        let (name, elem) = self.expected_vector(place)?;
        if matches!(
            self.resolve(&elem),
            TypeExpr::U64 | TypeExpr::I64 | TypeExpr::F64 | TypeExpr::Bool | TypeExpr::Str
        ) {
            *ty = Some(TypeExpr::Named(name.into()));
        }
        Some(elem)
    }

    /// The type of a vector literal with a first element of type `elem`.
    fn literal_ty(&self, elem: &TypeExpr) -> TypeExpr {
        let is_variant = |name: &str, variant: &str| {
            instance(&self.variants, name)
                .is_some_and(|(variants, _)| variants.iter().any(|v| v.name == variant))
        };
        let mut elem = elem;
        while let TypeExpr::Named(name) = elem {
            match self.aliases.target(name) {
                Some(target) => elem = target,
                None => break,
            }
        }
        literal_ty(elem, is_variant)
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
                if let Some((variants, subst)) = instance(&self.variants, ts)
                    && variants.iter().any(|v| v.name == *arg)
                {
                    return classify_try_variants(ts, variants, &subst);
                }
                by_name(&format!("{ts}<{arg}>")).or_else(|| by_name(ts))
            }
            _ => None,
        }
    }

    pub(crate) fn closure_result(
        &self,
        body: &Expr,
        outer: &dyn Fn(&str) -> VarTy,
    ) -> Option<TypeExpr> {
        self.typer(outer).closure_result(body)
    }

    pub(crate) fn expr_ty(&self, e: &Expr, outer: &dyn Fn(&str) -> VarTy) -> Option<TypeExpr> {
        self.typer(outer).expr(e)
    }

    /// Choose operations by storage, but instantiate the signature on the
    /// declared receiver so that reads and slices retain its refinements.
    pub(crate) fn instance_op(
        &self,
        owner: &str,
        method: &str,
    ) -> Option<&'static super::builtins::Op> {
        let lookup = |n: &str| super::builtins::lookup(n, method, false);
        lookup(owner).or_else(|| {
            let elem = vec_elem_ty(owner)?;
            let base = self.without_aliases(&elem);
            if base == elem || !word_elem(&base) {
                return None;
            }
            lookup(&map_elem_vec_ty(&base).display())
        })
    }

    /// A filter or copy keeps a word's declared type, including its condition.
    pub(crate) fn kept_pipeline(&self, elem: &TypeExpr) -> TypeExpr {
        if word_elem(self.resolve(elem)) {
            map_elem_vec_ty(elem)
        } else {
            pipeline_ty(elem)
        }
    }

    /// A word pipeline and a materialized vector both have type Vec. A checked
    /// sum needs a range or a pipeline step, even if a user method is named map.
    pub(crate) fn pipeline_method_elem(
        &self,
        ty: &TypeExpr,
        receiver: Option<&Expr>,
        method: &str,
        outer: &dyn Fn(&str) -> VarTy,
    ) -> Option<TypeExpr> {
        if !is_pipeline_method(method) {
            return None;
        }
        let elem = pipeline_elem_ty(ty).or_else(|| pipeline_elem_ty(&self.without_aliases(ty)))?;
        if matches!(method, "filter" | "collect")
            && let TypeExpr::Named(name) = self.resolve(ty)
        {
            return Some(vec_elem_ty(name).unwrap_or(elem));
        }
        if method == "sum" {
            let source = match receiver? {
                Expr::MethodCall {
                    receiver, method, ..
                } if receiver == "Range" && method == "new" => return Some(elem),
                Expr::MethodCall {
                    receiver, method, ..
                } if matches!(method.as_str(), "map" | "filter") => outer(receiver)??,
                Expr::MethodCallExpr {
                    receiver, method, ..
                } if matches!(method.as_str(), "map" | "filter") => {
                    self.expr_ty(receiver, outer)?
                }
                _ => return None,
            };
            pipeline_elem_ty(&self.without_aliases(&source))?;
        }
        Some(elem)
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
    pub(crate) fn member(&self, owner: &TypeExpr, name: &str) -> Option<TypeExpr> {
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
    fn method(&self, owner: &str, method: &str, args: &mut ArgTys) -> Option<TypeExpr> {
        self.returned(&self.method_sig(owner, method)?, args)
    }

    fn method_sig(&self, owner: &str, method: &str) -> Option<Signature> {
        let (base, owner_args) = match parse_generic_inst_str(owner) {
            Some((base, args)) => (base, args),
            None => (owner.to_string(), Vec::new()),
        };
        let owner = TypeExpr::Named(owner.to_string());
        self.methods
            .get(&(base, source_method(method).to_string()))?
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
                Some(m.sig.with(&subst))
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

    fn returned(&self, sig: &Signature, args: &mut ArgTys) -> Option<TypeExpr> {
        if sig.type_params.is_empty() {
            return Some(sig.ret.clone());
        }
        let known = self.type_args_by(&sig.type_params, (&sig.params, &sig.ret), args);
        let mut subst = known.ok()?;
        for tp in &sig.type_params {
            subst.entry(tp.clone()).or_insert(TypeExpr::U64);
        }
        Some(self.generic_result(&sig.ret, &subst))
    }

    /// `callbacks` for a call of `sig` with the arguments `args`.
    fn callbacks_of(&self, sig: &Signature, args: &mut ArgTys) -> Vec<Option<Takes>> {
        let known = self.type_args_by(&sig.type_params, (&sig.params, &sig.ret), args);
        let known = known.unwrap_or_else(|partial| partial);
        let callback = |param: &TypeExpr| {
            let (takes, _) = param.fn_signature()?;
            let decided = takes
                .iter()
                .map(|ty| !is_open(ty, &sig.type_params, &known));
            let gets = callback_gets(&takes, &known).into_iter().zip(decided);
            Some(gets.map(|(ty, decided)| decided.then_some(ty)).collect())
        };
        sig.params.iter().map(callback).collect()
    }

    /// The types that a call with the arguments `args` gives to `type_params`. A type parameter that
    /// no parameter mentions can get none. `Err` holds what is known when an argument that decides
    /// one of the others has an unknown or a wrong type.
    pub(crate) fn type_args(
        &self,
        type_params: &[String],
        sig: (&[TypeExpr], &TypeExpr),
        args: &[CallArg],
        outer: &dyn Fn(&str) -> VarTy,
    ) -> Result<Subst, Subst> {
        let mut typer = self.typer(outer);
        self.type_args_by(type_params, sig, &mut |nth, gets| {
            typer.arg(args, nth, gets)
        })
    }

    fn type_args_by(
        &self,
        type_params: &[String],
        (params, ret): (&[TypeExpr], &TypeExpr),
        args: &mut ArgTys,
    ) -> Result<Subst, Subst> {
        let mut subst = Subst::new();
        let mut complete = true;
        let mut left: Vec<_> = params.iter().enumerate().collect();
        while !left.is_empty() {
            let types: Vec<_> = left.iter().map(|(_, param)| *param).collect();
            let (nth, param) = left.remove(next_param(&types, type_params, &mut subst));
            let callback = param.fn_signature();
            let decides = callback.as_ref().map_or(param, |(_, ret)| ret);
            if !is_open(decides, type_params, &subst) {
                continue;
            }
            let gets = callback
                .as_ref()
                .map(|(takes, _)| callback_gets(takes, &subst));
            let found = args(nth, gets).map(|ty| match ty {
                // A value of a generic enum. Its type names the enum, not the variant.
                TypeExpr::Typestate(inst, _) if inst.contains('<') => TypeExpr::Named(inst),
                // An alias would make `f(x: Id)` and `f(x: u64)` two functions, and would put
                // its predicate on every result of type `T`.
                ty => self.aliases.expand(&ty),
            });
            if let Some(found) = found {
                unify_type_params(decides, &found, type_params, &mut subst);
            }
            complete &= !is_open(decides, type_params, &subst);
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
        if complete { Ok(subst) } else { Err(subst) }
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

/// Explicit exits need the bindings at the return site, including loop and pattern variables.
struct ClosureReturns<'a> {
    types: &'a DeclaredTypes,
    values: Vec<Option<TypeExpr>>,
}

impl ScopedWalk for ClosureReturns<'_> {
    fn types(&self) -> &DeclaredTypes {
        self.types
    }

    fn expr(&mut self, e: &mut Expr, env: &Env) {
        match e {
            Expr::Closure { .. } | Expr::Comptime { .. } | Expr::TierRpc { .. } => {}
            Expr::Handle { body, .. } => self.expr(body, env),
            _ => self.walk_expr(e, env),
        }
    }

    fn stmt(&mut self, stmt: &mut Stmt, env: &mut Env) {
        match stmt {
            Stmt::Spawn { .. } => return,
            Stmt::ParFor { start, end, .. } => {
                self.expr(start, env);
                self.expr(end, env);
                return;
            }
            Stmt::Return { value, .. } => match value {
                Some(e) if expr_always_terminates(e) => {}
                Some(e) => self.values.push(self.types.expr_ty(e, &lookup(env))),
                None => self.values.push(Some(TypeExpr::Unit)),
            },
            _ => {}
        }
        self.walk_stmt(stmt, env);
    }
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

    fn closure_result(&mut self, body: &'e Expr) -> Option<TypeExpr> {
        let mut names = BTreeSet::new();
        crate::opt::concurrent::collect_free_vars_expr(body, &BTreeSet::new(), &mut names);
        let env = names
            .iter()
            .filter_map(|name| {
                let name = name.strip_prefix("fn:").unwrap_or(name);
                self.var(name).map(|ty| (name.to_owned(), ty))
            })
            .collect();
        let mut exits = ClosureReturns {
            types: self.types,
            values: Vec::new(),
        };
        exits.expr(&mut body.clone(), &env);
        if exits.values.is_empty() {
            return self.expr(body);
        }
        if !expr_always_terminates(body) {
            exits.values.push(self.expr(body));
        }
        self.types.join(exits.values)
    }

    fn expr(&mut self, e: &'e Expr) -> Option<TypeExpr> {
        if let Some(block) = e.array_block() {
            return self.block(block);
        }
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
                BinOp::Eq | BinOp::Ne => {
                    let sides = [self.expr(lhs), self.expr(rhs)];
                    types.depends_on(TypeExpr::Bool, sides.iter().flatten())
                }
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or => {
                    TypeExpr::Bool
                }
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
            } => types.part(&self.expr(base)?, field)?,
            Expr::TableIndex { table, key, .. } if !types.tables.contains(table) => {
                let index = self.expr(key);
                types.index_result(&self.var(table)??, index.as_ref())?
            }
            Expr::TableIndex { table, .. } => TypeExpr::Named(table.clone()),
            Expr::StructLit { name, fields, .. } => {
                if matches!(name.as_str(), "Tuple2" | "Tuple3" | "Tuple4") && !fields.is_empty() {
                    let mut elems = vec![TypeExpr::U64.display(); fields.len()];
                    for (field, fe) in fields {
                        let slot = elems.get_mut(tuple_index(field)?)?;
                        if let Some(ty) = self.expr(fe) {
                            *slot = types.widened(ty).display();
                        }
                    }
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
                self.method_call_on_ty(rty, Some(receiver), method, args)?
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
                let ret = self.closure_result(body);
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
                    FormatPart::Expr(e) => self.expr(e).is_some_and(|ty| types.has_tainted(&ty)),
                    FormatPart::Lit(_) => false,
                });
                if tainted {
                    TypeExpr::Tainted(Box::new(TypeExpr::Str))
                } else {
                    TypeExpr::Str
                }
            }
            Expr::VecLit { elems, ty, .. } => match (ty, elems.first()) {
                (Some(ty), _) => ty.clone(),
                (None, None) => TypeExpr::Named("Vec".into()),
                (None, Some(first)) => match signed_int_vector(elems) {
                    Some(name) => TypeExpr::Named(name),
                    None => types.literal_ty(&self.expr(first)?),
                },
            },
        })
    }

    fn call(&mut self, callee: &str, args: &'e [CallArg]) -> Option<TypeExpr> {
        match (callee, args) {
            // Array lowering asks for types before shorthand constructors are expanded.
            ("Some", [arg]) => {
                return Some(generic_instance("Option", &self.expr(&arg.expr)?.display()));
            }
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
        self.returned(callee, |typer, nth, gets| typer.arg(args, nth, gets))
    }

    /// What `callee` returns for arguments of these types.
    fn returned(
        &mut self,
        callee: &str,
        mut args: impl FnMut(&mut Self, usize, Option<Vec<TypeExpr>>) -> Option<TypeExpr>,
    ) -> Option<TypeExpr> {
        let types = self.types;
        let var = self.var(callee);
        if hides_fn(&var) {
            let (takes, ret) = closure_sig(&var??)?;
            let mut params = Subst::new();
            for nth in 0..takes.len() {
                let param = closure_param(nth);
                match args(self, nth, None) {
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
            return types.returned(sig, &mut |nth, gets| args(self, nth, gets));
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
                return Some(types.callbacks_of(sig, &mut |nth, gets| self.arg(args, nth, gets)));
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
        if let Some(elem) = pipeline_elem_ty(&types.without_aliases(&receiver))
            .filter(|_| is_pipeline_method(method))
        {
            return Some(match args.as_slice() {
                [_] => vec![Some(vec![Some(elem)])],
                [_, _] => {
                    let acc = self.pipeline_method(elem.clone(), method, args);
                    vec![None, Some(vec![acc, Some(elem)])]
                }
                _ => Vec::new(),
            });
        }
        let args = &mut |nth, gets| self.arg(args, nth, gets);
        let mut of_owner = |owner: &str| {
            let sig = types.method_sig(owner, method)?;
            Some(types.callbacks_of(&sig, args))
        };
        match &receiver {
            TypeExpr::Named(owner) => of_owner(owner),
            TypeExpr::Typestate(owner, arg) => {
                of_owner(owner).or_else(|| of_owner(&format!("{owner}<{arg}>")))
            }
            _ => None,
        }
    }

    /// See `ArgTys`.
    fn arg(
        &mut self,
        args: &'e [CallArg],
        nth: usize,
        gets: Option<Vec<TypeExpr>>,
    ) -> Option<TypeExpr> {
        let arg = &args.get(nth)?.expr;
        match gets {
            Some(gets) => self.returned_by(arg, gets),
            None => self.expr(arg),
        }
    }

    fn method_call_on_ty(
        &mut self,
        ty: TypeExpr,
        receiver: Option<&Expr>,
        method: &str,
        args: &'e [CallArg],
    ) -> Option<TypeExpr> {
        let types = self.types;
        let resolved = types.resolve(&ty);
        if let Some(elem) =
            types.pipeline_method_elem(resolved, receiver, method, &|name| self.var(name))
        {
            return self.pipeline_method(elem, method, args);
        }
        if method == "clone" && types.can_clone(&ty) {
            return Some(ty);
        }
        if let TypeExpr::Named(owner) = resolved
            && let Some(ret) = lowered_method_ty(owner, method)
                .or_else(|| types.instance_op(owner, method).map(|op| op.result(owner)))
        {
            let gets: Vec<_> = args
                .first()
                .and_then(|a| self.expr(&a.expr))
                .into_iter()
                .collect();
            return Some(types.container_result(ret, owner, method, &gets));
        }
        let args = &mut |nth, gets| self.arg(args, nth, gets);
        match resolved {
            TypeExpr::Str => {
                let ret = container_method_ty("str", method)?;
                Some(types.text_result(ret, std::slice::from_ref(&ty)))
            }
            TypeExpr::Named(owner) => types
                .method(owner, method, args)
                .or_else(|| types.bound_method(owner, method)),
            TypeExpr::Typestate(owner, arg) => types
                .method(owner, method, args)
                .or_else(|| types.method(&format!("{owner}<{arg}>"), method, args)),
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
                let ret = self.returned_by(&f.expr, vec![elem]);
                let ret = ret.unwrap_or(TypeExpr::U64);
                Some(pipeline_ty(self.types.resolve(&ret)))
            }
            ("filter" | "collect", _) => Some(self.types.kept_pipeline(&elem)),
            ("sum", _) => Some(elem),
            ("count", _) => Some(TypeExpr::U64),
            ("any" | "all", _) => Some(TypeExpr::Bool),
            ("find", _) => Some(TypeExpr::I64),
            ("fold", [init, f]) => {
                let init = self.expr(&init.expr)?;
                let init = self.types.resolve(&init).clone();
                let returned = |acc: &TypeExpr| {
                    let ret = self.returned_by(&f.expr, vec![acc.clone(), elem.clone()]);
                    ret.map_or_else(|| acc.clone(), |ret| self.types.resolve(&ret).clone())
                };
                Some(fold_ty(init, returned).unwrap_or(TypeExpr::U64))
            }
            _ => None,
        }
    }

    /// What the callback `f` returns if it gets values of the types `gets`.
    fn returned_by(&mut self, f: &'e Expr, gets: Vec<TypeExpr>) -> Option<TypeExpr> {
        match f {
            Expr::Closure { params, body, .. } => {
                let outer = self.locals.len();
                let gets = gets.into_iter().map(Some);
                self.locals
                    .extend(params.iter().map(String::as_str).zip(gets));
                let ret = self.closure_result(body);
                self.locals.truncate(outer);
                ret
            }
            Expr::Var(name, _) => self.returned(name, |_, nth, _| gets.get(nth).cloned()),
            _ => None,
        }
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
            if !super::builtins::is_text_module(receiver) {
                return Some(ty);
            }
            let gets: Vec<_> = args.iter().filter_map(|a| self.expr(&a.expr)).collect();
            return Some(types.text_result(ty, &gets));
        }
        if let Some(ty) = self.var(receiver) {
            return self.method_call_on_ty(ty?, None, method, args);
        }
        if types.tables.contains(receiver) {
            let ret = table_method_ty(receiver, method)?;
            return Some(types.table_result(ret, receiver, method, args));
        }
        let args = &mut |nth, gets| self.arg(args, nth, gets);
        if let Some(ty) = types.method(receiver, method, args) {
            return Some(ty);
        }
        if types.effects.contains_key(receiver) {
            return Some(types.effect_op(receiver, method)?.ret_ty.clone());
        }
        None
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
                        .and_then(|t| self.types.part(t, &format!("_{i}")));
                    self.push_pattern_bindings(sub, elem_ty, scrutinee);
                }
            }
            Pattern::Or(pats) => {
                for sub in pats {
                    self.push_pattern_bindings(sub, pat_ty.clone(), scrutinee);
                }
            }
            Pattern::Bind(name) => self.locals.push((name, pat_ty)),
            Pattern::Variant {
                variant,
                bind: Some(name),
                payload: true,
                ..
            } => {
                // Parenthesized bindings project the payload. Only `as` binds the variant.
                let payload = pat_ty.and_then(|ty| {
                    let owner = self.types.without_aliases(&ty);
                    let (base, args) = match &owner {
                        TypeExpr::Typestate(ts, tag) if tag == variant => {
                            parse_generic_inst_str(ts)?
                        }
                        _ => parse_generic_inst_str(&owner.display())?,
                    };
                    match (base.as_str(), variant.as_str(), args.as_slice()) {
                        ("Option", "Some", [t])
                        | ("Result", "Ok", [t, _])
                        | ("Result", "Err", [_, t]) => Some(t.clone()),
                        _ => None,
                    }
                });
                self.locals.push((name, payload));
            }
            _ => {
                if let Some((name, ty)) = self.bound(pattern, scrutinee) {
                    let ty = match (&pat_ty, ty) {
                        (Some(whole), Some(ty)) => Some(self.types.part_of(whole, ty)),
                        (_, ty) => ty,
                    };
                    self.locals.push((name, ty));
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
                ..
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
    super::builtins::lookup(module, method, true).map(|op| op.result(module))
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

pub(crate) fn view_projection_ty(
    types: &DeclaredTypes,
    ty: &TypeExpr,
    method: &str,
) -> Option<TypeExpr> {
    let TypeExpr::Named(name) = &types.without_aliases(ty) else {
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
    super::builtins::lookup(container, method, false).map(|op| op.result(container))
}

/// What a method of a value of the built-in type `container` returns in a program that the
/// compiler changed. The methods that only the compiler may call are here, and not in
/// `container_method_ty`, so the checker knows none of them.
pub(crate) fn lowered_method_ty(container: &str, method: &str) -> Option<TypeExpr> {
    match method {
        "get_unchecked" | "__pop" => vec_elem_ty(container),
        "set_unchecked" => vec_elem_ty(container).map(|_| TypeExpr::Unit),
        _ => owner_method_ty(method).or_else(|| container_method_ty(container, method)),
    }
}

/// Compiler operations on a share, independent of the type of the container.
pub(crate) fn owner_method_ty(method: &str) -> Option<TypeExpr> {
    match method {
        "__drop" | "__retain" => Some(TypeExpr::Unit),
        "__last" => Some(TypeExpr::Bool),
        _ => None,
    }
}

pub(crate) fn table_method_ty(table: &str, method: &str) -> Option<TypeExpr> {
    super::builtins::lookup(super::builtins::TABLE, method, false).map(|op| op.result(table))
}

/// Snapshots store full words. Only packed elements change their spelling:
/// a different alias can carry a condition that later writes must still check.
pub(crate) fn map_elem_vec_ty(ty: &TypeExpr) -> TypeExpr {
    generic_instance("Vec", &loaded_ty(ty.clone()).display())
}

pub(crate) fn vec_elem_ty(container: &str) -> Option<TypeExpr> {
    if container == "Vec" {
        return Some(TypeExpr::U64);
    }
    let elem = container.strip_prefix("Vec<")?.strip_suffix('>')?;
    Some(loaded_ty(TypeExpr::parse(elem)))
}

/// Infer the sign before checking any element, including magnitudes before the first minus.
pub(crate) fn signed_int_vector(elems: &[Expr]) -> Option<String> {
    let mut signed = false;
    for elem in elems {
        match elem {
            Expr::IntLit(n, _) => signed |= *n < 0,
            Expr::Unary {
                op: UnaryOp::Neg,
                expr,
                ..
            } if matches!(expr.as_ref(), Expr::IntLit(..)) => signed = true,
            _ => return None,
        }
    }
    signed.then(|| "Vec<i64>".into())
}

/// The type of a vector literal in no place with a type. `first` is the type of its first element,
/// behind its aliases, and `is_variant` says whether an enum of this name has this variant.
pub(crate) fn literal_ty(
    first: &TypeExpr,
    is_variant: impl FnOnce(&str, &str) -> bool,
) -> TypeExpr {
    TypeExpr::Named(match first {
        TypeExpr::U64 => "Vec".into(),
        TypeExpr::Typestate(name, variant) if is_variant(name, variant) => format!("Vec<{name}>"),
        elem => format!("Vec<{}>", elem.display()),
    })
}

/// The type of a value that comes out of a vector which keeps it as a `ty`.
fn loaded_ty(ty: TypeExpr) -> TypeExpr {
    match ty {
        TypeExpr::Named(n) if n == "u8" => TypeExpr::U64,
        TypeExpr::Named(n) if n == "f32" => TypeExpr::F64,
        ty => ty,
    }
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
        TypeExpr::I64 => found == &TypeExpr::U64,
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
    format!(
        "{wrong}; make a vector for the type of the value, as `let mut v: Vec<str> = [];` for strings"
    )
}

/// The type of `x[i]` for an `x` of type `container`.
pub(super) fn container_elem_ty(container: &TypeExpr) -> Option<TypeExpr> {
    // The text of a union can start and end like a container, too.
    let TypeExpr::Named(name) = container else {
        return None;
    };
    vec_elem_ty(name).or_else(|| Some(parse_map_kv_tys(name)?.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_container_of_a_type_with_a_drop_can_still_have_many_owners() {
        let source = "module m
            struct Res { n: u64 }
            struct Plain { v: Vec<u64> }
            struct Own { r: Res }
            struct Shares { rows: Vec<Res> }
            enum Slot { Free, Full { r: Res } }
            impl Drop for Res { fn drop(self) { } }
            fn main() -> u64 { 0 }";
        let types = DeclaredTypes::of(&crate::parser::parse_module(source).unwrap());
        for (ty, anywhere, outside) in [
            ("Res", true, true),
            ("Own", true, true),
            ("Slot", true, true),
            ("Plain", false, false),
            ("Shares", true, false),
            ("Vec<Res>", true, false),
            ("Map<u64, Vec<Slot>>", true, false),
            ("Channel<Own>", true, false),
            ("Vec<Plain>", false, false),
        ] {
            let ty = TypeExpr::parse(ty);
            assert_eq!(types.has_custom_drop(&ty), anywhere, "{ty:?}");
            let found = types.has_custom_drop_outside_containers(&ty);
            assert_eq!(found, outside, "{ty:?}");
        }
    }
}
