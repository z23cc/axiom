//! Vectors, maps and channels own their elements. The runtime knows only words, so each type of
//! container whose elements need a drop gets its functions here. They drop an element when its
//! container ends, and when `set`, `remove` or `clear` takes it out of a vector or a map. What
//! `recv` takes out of a channel belongs to the receiver.
//!
//! An element that was read can stay in use after its container has dropped it, so whoever has it
//! owns a share of each container in it, and so does each copy of the elements: the `values` of a
//! map, and a `slice` of a vector or the copy that a loop goes through. A struct or an enum gets the
//! functions `keep` and `free` for that. They do not run the `drop` of a type: only the container
//! does. So an element with a `drop` of the program is borrowed, and its copies have no share.

use super::*;
use crate::opt::generic_fns::{Env, lookup};
use crate::opt::scoped::ScopedWalk;
use crate::verify::check::parse_map_kv_tys;

/// `DROP` stands for the drop of a value of the element type, and `Of` for the type of a parameter.
/// `__last` ends a share, unless it is the last one. So it is true for one owner only, also when the
/// owners are in different tasks.
const MAP: &str = "
fn values(of: Of) -> Of {
    let copy = of.values();
    for i in 0..copy.len() { let was = copy.get(i); KEEP(was); }
    copy
}
fn end(of: Of) {
    if of.__last() {
        let keys = of.keys();
        for i in 0..keys.len() { let was = of.get(keys.get(i)); DROP(was); }
        keys.__drop();
        of.__drop();
    }
}
fn clear(of: Of) {
    let keys = of.keys();
    for i in 0..keys.len() { let was = of.get(keys.get(i)); DROP(was); }
    keys.__drop();
    of.clear();
}
fn set(of: Of, key: Of, new: Of) {
    if of.has(key) {
        let was = of.get(key);
        of.set(key, new);
        DROP(was);
    } else {
        of.set(key, new);
    }
}
fn remove(of: Of, key: Of) -> bool {
    if of.has(key) {
        let was = of.get(key);
        of.remove(key);
        DROP(was);
        return true;
    }
    false
}";

const VECTOR: &str = "
fn end(of: Of) {
    if of.__last() {
        for i in 0..of.len() { let was = of.get(i); DROP(was); }
        of.__drop();
    }
}
fn set(of: Of, key: Of, new: Of) {
    let was = of.get(key);
    of.set(key, new);
    DROP(was);
}
fn snapshot(of: Of, key: Of, limit: Of) -> Of {
    let copy = of.slice(key, limit);
    for i in 0..copy.len() { let was = copy.get(i); KEEP(was); }
    copy
}";

const CHANNEL: &str = "
fn end(of: Of) {
    if of.__last() {
        while of.len() > 0 { let was = of.recv(); DROP(was); }
        of.__drop();
    }
}";

/// Lets each container in `m` drop its values. `ip` is from before the drops were inserted.
pub(super) fn drop_elements(m: &mut Module, ip: &mut InterprocInfo) {
    let mut pass = Elements {
        ip,
        fns: BTreeMap::new(),
        glue: BTreeMap::new(),
        releases: BTreeMap::new(),
        work_types: Vec::new(),
    };
    pass.release_recursive(m);
    for item in &mut m.items {
        match item {
            Item::Fn(f) if f.type_params.is_empty() => pass.function(f),
            Item::Test(t) => pass.block(&mut t.body, &Env::new()),
            Item::Impl(im) if im.type_params.is_empty() => {
                im.methods.iter_mut().for_each(|f| pass.function(f));
            }
            _ => {}
        }
    }
    let effects: BTreeSet<_> = (m.items.iter())
        .filter_map(|item| match item {
            Item::Impl(im) if im.trait_name == "Drop" => Some(&im.methods),
            _ => None,
        })
        .flatten()
        .flat_map(|f| f.uses.iter().cloned())
        .collect();
    for mut f in pass.fns.into_values() {
        f.is_drop_glue = true;
        f.uses = effects.iter().cloned().collect();
        m.items.push(Item::Fn(f));
    }
    m.items.extend(pass.work_types);
}

/// The name of the function that keeps or frees the containers in a value of the type `name`. No
/// type has a name that begins with a digit.
pub(super) fn parts_fn(action: &str, name: &str) -> String {
    format!("{PARTS}{action}_{name}")
}

/// Whether `callee` drops elements of its first argument, or takes them out. The first argument is a
/// handle, so nothing at the call tells that it changes.
pub(crate) fn is_element_drop(callee: &str) -> bool {
    let nth = callee.strip_prefix("__ax_drop_glue_");
    nth.is_some_and(|nth| nth.starts_with(|c: char| c.is_ascii_digit()))
}

/// Other passes know the drop of a value by the start of this prefix.
const PARTS: &str = "__ax_drop_glue_0";

pub(super) struct Elements<'a> {
    pub(super) ip: &'a mut InterprocInfo,
    /// The function for each type and action.
    pub(super) fns: BTreeMap<(String, String), FnDef>,
    /// The drops of the structs and enums that can contain themselves, as nested calls.
    pub(super) glue: BTreeMap<String, Block>,
    /// The function with the work list for each type that can contain itself, and the variant of the
    /// values on the list that holds one.
    pub(super) releases: BTreeMap<String, (String, String)>,
    pub(super) work_types: Vec<Item>,
}

impl Elements<'_> {
    /// Gives the drop of each struct and enum that can contain itself a work list.
    fn release_recursive(&mut self, m: &mut Module) {
        let named = |name: &String| TypeExpr::Named(name.clone());
        let mut found = Vec::new();
        for item in &mut m.items {
            let Item::Fn(f) = item else { continue };
            let nth = self.ip.drop_fn_names.iter().position(|it| *it == f.name);
            let Some(name) = nth.and_then(|nth| self.ip.custom.get(nth)) else {
                continue;
            };
            if !self.ip.cycle_of(&named(name)).is_empty() {
                self.glue.insert(name.clone(), f.body.clone());
                found.push((name.clone(), f));
            }
        }
        for (name, f) in found {
            if let Some(release) = self.release_of(&named(&name), "self") {
                f.body = template(&format!("fn drop(it: u64) {{ {release} }}"), "drop").body;
            }
        }
    }

    /// The function that drops a value of type `ty`, or nothing if the container does it.
    pub(super) fn drop_fn(&mut self, ty: &TypeExpr) -> String {
        match self.ip.kind_from_type(ty) {
            Some(OwnedKind::Custom(nth)) => self.ip.drop_fn_names[nth].clone(),
            _ => self.function_for(ty, "__drop").unwrap_or_default(),
        }
    }

    /// The function that does what `method` of a value of type `of` does, and drops what it takes
    /// out. `None` if nothing in such a value needs a drop.
    pub(super) fn function_for(&mut self, of: &TypeExpr, method: &str) -> Option<String> {
        let of = self.ip.resolve_ty(of);
        let TypeExpr::Named(name) = of else {
            return None;
        };
        let (elem, kind) = self.ip.owned_element(of)?;
        let (key, source) = match self.ip.kind_from_type(of)? {
            OwnedKind::Map | OwnedKind::StrMap => (parse_map_kv_tys(name)?.0, MAP),
            OwnedKind::Vec => (TypeExpr::U64, VECTOR),
            OwnedKind::Channel => (TypeExpr::Unit, CHANNEL),
            _ => return None,
        };
        let action = match method {
            "__drop" => "end",
            "set" | "set_unchecked" if source == VECTOR => "set",
            // A mutating for-in loop copies the vector words. Its snapshot needs
            // a share of each row before the loop can replace any original.
            "slice" if source == VECTOR && !self.has_one_owner(&elem) => "snapshot",
            "values" | "set" | "remove" | "clear" if source == MAP => method,
            _ => return None,
        };
        let at = (name.clone(), action.to_string());
        if !self.fns.contains_key(&at) {
            let of = of.clone();
            let release = (action == "end")
                .then(|| self.release_of(&of, "of"))
                .flatten();
            let mut f = match &release {
                Some(release) => {
                    let source = format!("fn end(of: Of) {{ if of.__last() {{ {release} }} }}");
                    template(&source, action)
                }
                None => template(source, action),
            };
            for param in &mut f.params {
                param.ty = match param.name.as_str() {
                    "of" => of.clone(),
                    "key" | "limit" => key.clone(),
                    _ => elem.clone(),
                };
            }
            // The map that a value of the map has in itself drops its values, too.
            let dropped = match kind {
                _ if release.is_some() => String::new(),
                _ if matches!(action, "snapshot" | "values") => {
                    f.ret_ty = if action == "snapshot" {
                        of.clone()
                    } else {
                        crate::verify::expr_ty::map_elem_vec_ty(&elem)
                    };
                    if matches!(kind, OwnedKind::Custom(_)) {
                        self.parts_of(&self.type_name(&elem), "keep")
                    } else {
                        String::new()
                    }
                }
                _ => self.drop_fn(&elem),
            };
            set_drops(&mut f.body, &elem, &dropped);
            f.name = format!("__ax_drop_glue_{}_{action}", self.fns.len() + 1);
            // The walk infers the type of a let after rewriting its initializer. Without
            // the snapshot signature it would release only the outer vector.
            self.ip.declared_types.record_fn(&f);
            self.fns.insert(at.clone(), f);
        }
        Some(self.fns[&at].name.clone())
    }

    /// The function that does `action` with each container in a struct or an enum.
    fn parts_of(&mut self, name: &str, action: &str) -> String {
        let fn_name = parts_fn(action, name);
        let at = (name.to_string(), action.to_string());
        if self.fns.contains_key(&at) {
            return fn_name;
        }
        let mut f = template("fn parts(one: Of) {}", "parts");
        f.name = fn_name.clone();
        f.params[0].ty = TypeExpr::Named(name.into());
        // A type can have itself in a part.
        self.fns.insert(at.clone(), f.clone());
        let span = f.span;
        if let Some(fields) = self.ip.struct_owned_fields.get(name).cloned() {
            f.body.stmts = self.each_part(name, None, &fields, action, span);
        } else {
            let mut arms = Vec::new();
            let variants: Vec<_> = self
                .ip
                .enum_owned_fields
                .iter()
                .filter(|((owner, _), _)| owner == name)
                .map(|((_, variant), fields)| (variant.clone(), fields.clone()))
                .collect();
            for (variant, fields) in variants {
                let stmts = self.each_part(name, Some(&variant), &fields, action, span);
                arms.push(variant_arm(name, &variant, unit_block(stmts, span), span));
            }
            arms.push(MatchArm {
                pattern: Pattern::Wildcard,
                guard: None,
                body: Expr::UnitLit(span),
                span,
            });
            let scrutinee = Box::new(Expr::Var("one".into(), span));
            let expr = Expr::Match {
                scrutinee,
                arms,
                span,
            };
            f.body.stmts.push(Stmt::ExprStmt { expr, span });
        }
        self.function(&mut f);
        self.fns.insert(at, f);
        fn_name
    }

    fn each_part(
        &mut self,
        owner: &str,
        variant: Option<&str>,
        fields: &BTreeSet<String>,
        action: &str,
        span: Span,
    ) -> Vec<Stmt> {
        let mut stmts = Vec::new();
        for field in fields {
            let ip = &self.ip;
            let ty = match variant {
                Some(variant) => ip.declared_types.variant_field(owner, variant, field),
                None => ip.declared_types.field(owner, field),
            };
            let Some((ty, kind)) = ty.and_then(|ty| Some((ty, ip.kind_from_type(ty)?))) else {
                continue;
            };
            let part = format!("its_{field}");
            stmts.push(Stmt::Let {
                mutable: false,
                name: part.clone(),
                ty: Some(ty.clone()),
                value: Expr::FieldAccess {
                    expr: Box::new(Expr::Var("one".into(), span)),
                    field: field.clone(),
                    span,
                },
                span,
            });
            let expr = match kind {
                OwnedKind::Custom(_) => {
                    let name = self.type_name(ty);
                    Expr::Call {
                        callee: self.parts_of(&name, action),
                        args: vec![CallArg::read(Expr::Var(part, span))],
                        span,
                    }
                }
                _ => Expr::MethodCall {
                    receiver: part,
                    method: match action {
                        "keep" => "__retain".into(),
                        _ => "__drop".into(),
                    },
                    args: Vec::new(),
                    span,
                },
            };
            stmts.push(Stmt::ExprStmt { expr, span });
        }
        stmts
    }

    /// Whether a copy of an element of this type cannot have a share of its own.
    fn has_one_owner(&self, elem: &TypeExpr) -> bool {
        self.types().has_custom_drop_outside_containers(elem)
    }

    pub(super) fn type_name(&self, ty: &TypeExpr) -> String {
        match self.ip.resolve_ty(ty) {
            TypeExpr::Named(name) | TypeExpr::Typestate(name, _) => name.clone(),
            ty => ty.display(),
        }
    }

    fn call(&mut self, of: &Expr, method: &str, args: &[CallArg], env: &Env) -> Option<Expr> {
        let ty = self.types().expr_ty(of, &lookup(env))?;
        if method == "__drop"
            && matches!(of, Expr::Var(name, _) if name.starts_with(LOOP_SNAPSHOT))
            && self
                .ip
                .owned_element(&ty)
                .is_some_and(|(elem, _)| self.has_one_owner(&elem))
        {
            // Copied custom resources have no retain operation. Only the original
            // vector may invoke their destructors. Keep the raw buffer release.
            return None;
        }
        let callee = self.function_for(&ty, method)?;
        let span = of.span();
        let of = CallArg {
            mode: ParamMode::Read,
            expr: of.clone(),
            span,
        };
        let args = std::iter::once(of).chain(args.iter().cloned()).collect();
        Some(Expr::Call { callee, args, span })
    }
}

impl ScopedWalk for Elements<'_> {
    fn types(&self) -> &DeclaredTypes {
        &self.ip.declared_types
    }

    fn expr(&mut self, e: &mut Expr, env: &Env) {
        self.walk_expr(e, env);
        let call = match e {
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } if env.contains_key(receiver) => {
                let of = Expr::Var(receiver.clone(), *span);
                self.call(&of, method, args, env)
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => self.call(receiver, method, args, env),
            Expr::Call { callee, .. } => {
                let part = callee.strip_prefix(PARTS).and_then(|it| it.split_once('_'));
                if let Some((action, name)) = part {
                    self.parts_of(name, action);
                }
                None
            }
            _ => None,
        };
        if let Some(call) = call {
            *e = call;
        }
    }

    fn stmt(&mut self, stmt: &mut Stmt, env: &mut Env) {
        self.walk_stmt(stmt, env);
        let Stmt::Assign {
            target: LValue::Index { base, index, .. },
            value,
            span,
            ..
        } = stmt
        else {
            return;
        };
        let span = *span;
        let arg = |expr: &Expr| CallArg {
            mode: ParamMode::Read,
            expr: expr.clone(),
            span,
        };
        let of = Expr::Var(base.clone(), span);
        let args = [arg(index), arg(value)];
        if let Some(expr) = self.call(&of, "set", &args, env) {
            *stmt = Stmt::ExprStmt { expr, span };
        }
    }
}

/// `owner.variant as one => { .. }`
pub(super) fn variant_arm(owner: &str, variant: &str, body: Block, span: Span) -> MatchArm {
    MatchArm {
        pattern: Pattern::Variant {
            typestate: owner.into(),
            variant: variant.into(),
            bind: Some("one".into()),
            payload: false,
        },
        guard: None,
        body: Expr::IfExpr {
            cond: Box::new(Expr::BoolLit(true, span)),
            then_blk: body,
            else_blk: unit_block(Vec::new(), span),
            span,
        },
        span,
    }
}

pub(super) fn unit_block(stmts: Vec<Stmt>, span: Span) -> Block {
    Block {
        stmts,
        tail: Some(Box::new(Expr::UnitLit(span))),
        span,
    }
}

pub(super) fn template(source: &str, name: &str) -> FnDef {
    let fns = crate::parser::parse_module(source).expect("the source is part of the compiler");
    let mut fns = fns.items.into_iter().filter_map(|item| match item {
        Item::Fn(f) if f.name == name => Some(f),
        _ => None,
    });
    let mut f = (fns.next()).expect("the source has a function for each action");
    crate::opt::shorthand::unmark_option_reads(&mut f.body);
    f
}

/// Fills in the drop of each `was`, which has the type `elem`. It is a container if no function
/// drops it.
pub(super) fn set_drops(blk: &mut Block, elem: &TypeExpr, dropped: &str) {
    for stmt in &mut blk.stmts {
        match stmt {
            Stmt::Let { name, ty, .. } if name == "was" => *ty = Some(elem.clone()),
            Stmt::ExprStmt { expr, .. } => {
                let span = expr.span();
                match expr {
                    Expr::Call { callee, .. }
                        if matches!(callee.as_str(), "DROP" | "KEEP") && !dropped.is_empty() =>
                    {
                        *callee = dropped.to_string();
                    }
                    Expr::Call { callee, .. } if matches!(callee.as_str(), "DROP" | "KEEP") => {
                        let method = if callee == "KEEP" {
                            "__retain"
                        } else {
                            "__drop"
                        };
                        *expr = Expr::MethodCall {
                            receiver: "was".into(),
                            method: method.into(),
                            args: Vec::new(),
                            span,
                        };
                    }
                    _ => {}
                }
            }
            Stmt::If {
                then_blk, else_blk, ..
            } => {
                for blk in std::iter::once(then_blk).chain(else_blk) {
                    set_drops(blk, elem, dropped);
                }
            }
            Stmt::While { body, .. } | Stmt::ForRange { body, .. } => {
                set_drops(body, elem, dropped);
            }
            _ => {}
        }
    }
}
