//! Turns closures, callbacks and effect handlers into functions.
//!
//! No engine has a value for a closure. So this pass follows each one from the place that makes it
//! to the calls, and makes a function out of it there, which gets what the closure captured as
//! arguments. A function with a parameter of a function type is a template: each set of callbacks
//! that calls give to it makes one copy, and a recursive call in the copy finds the copy again.
//!
//! An operation of an effect is a callback, too: a function that `uses` the effect gets the arms of
//! the `handle` around the call.
//!
//! The pass runs on the full syntax, before the other lowerings. They only see functions, whose
//! parameters all have a type.

use super::ergonomics::Locals;
use super::*;
use crate::opt::concurrent::collect_free_vars_expr;
use crate::opt::egraph::{
    collect_expr_mutated_vars, collect_loop_mutated_vars, collect_stmt_mutated_vars, MutatedVars,
};
use crate::opt::operands::is_place;
use crate::opt::walk::{each_expr, expr_parts, Part};
use crate::verify::expr_ty::{is_pipeline_method, pipeline_elem_ty, DeclaredTypes};
use std::cell::RefCell;
use std::rc::Rc;

/// The start of the name of a function that was a closure.
pub(crate) const CLOSURE_HELPER: &str = "__ax_closure_";

/// The start of the name of a call that no engine can run. The reason follows.
pub(crate) const REFUSED_CALL: &str = "__refused: ";

/// Refuses a call of `callee`. The name cannot stay, because a function can have it, too.
fn refused(callee: &str, reason: &str, span: Span) -> Expr {
    Expr::Call {
        callee: format!("{REFUSED_CALL}cannot call `{callee}` here: {reason}"),
        args: Vec::new(),
        span,
    }
}

/// The variables that the closure with these `params` and this `body` uses.
pub(super) fn free_vars(params: &[String], body: &Expr) -> BTreeSet<String> {
    let bound = params.iter().cloned().collect();
    let mut used = BTreeSet::new();
    collect_free_vars_expr(body, &bound, &mut used);
    used
}

/// The last statement of a block that changes each variable, for a block that makes closures. The
/// tail of the block comes after the statements.
#[derive(Default)]
struct LastChanges {
    at: usize,
    rebound: BTreeMap<String, usize>,
    in_place: BTreeMap<String, usize>,
}

impl LastChanges {
    fn of(blk: &Block) -> Self {
        let mut changes = LastChanges::default();
        let makes_closure = |stmt: &Stmt| {
            matches!(
                stmt,
                Stmt::Let {
                    value: Expr::Closure { .. },
                    ..
                }
            )
        };
        if blk.stmts.iter().any(makes_closure) {
            for stmt in &blk.stmts {
                collect_stmt_mutated_vars(stmt, &mut changes);
                changes.at += 1;
            }
            if let Some(tail) = &blk.tail {
                collect_expr_mutated_vars(tail, &mut changes);
            }
        }
        changes
    }

    /// The changes that `code` makes after a closure.
    fn later<'e>(code: impl IntoIterator<Item = &'e Expr>) -> Self {
        let mut changes = LastChanges {
            at: 1,
            ..LastChanges::default()
        };
        for e in code {
            collect_expr_mutated_vars(e, &mut changes);
        }
        changes
    }

    /// Whether a statement after `at` changes `name`, with or without a change `in_place`.
    fn after(&self, at: usize, name: &str, in_place: bool) -> bool {
        let is_after = |last: &BTreeMap<String, usize>| last.get(name).is_some_and(|&n| n > at);
        is_after(&self.rebound) || (in_place && is_after(&self.in_place))
    }
}

impl MutatedVars for LastChanges {
    fn rebound(&mut self, name: &str) {
        self.rebound.insert(name.to_string(), self.at);
    }

    fn changed_in_place(&mut self, name: &str) {
        self.in_place.insert(name.to_string(), self.at);
    }
}

/// The function type of a callback: its parameters and what it returns.
type Sig = (Vec<TypeExpr>, TypeExpr);

/// What the name of a callback stands for.
#[derive(Clone)]
enum Callback {
    Fn(String),
    Closure {
        closure: Rc<Closure>,
        /// The variables that hold the values of `closure.captures`.
        kept: Vec<String>,
    },
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum CallbackId {
    Fn(String),
    Closure(usize),
}

impl Callback {
    fn id(&self) -> CallbackId {
        match self {
            Callback::Fn(name) => CallbackId::Fn(name.clone()),
            Callback::Closure { closure, .. } => CallbackId::Closure(closure.id),
        }
    }

    fn kept(&self) -> &[String] {
        match self {
            Callback::Fn(_) => &[],
            Callback::Closure { kept, .. } => kept,
        }
    }
}

/// A callback, and the type that its variable or its parameter declares.
#[derive(Clone)]
struct Named {
    callback: Callback,
    ty: Option<TypeExpr>,
    sig: Option<Sig>,
}

type Callbacks = BTreeMap<String, Named>;

struct Closure {
    id: usize,
    source: Source,
    params: Vec<String>,
    body: Expr,
    /// The variables around the closure that the body uses, and their types.
    captures: Vec<(String, Option<TypeExpr>)>,
    /// Whether the body, or one of `callees`, changes a value in place.
    changes: bool,
    /// The callbacks around this one that the body calls. `captures` has what they captured.
    callees: Callbacks,
    /// The names of the functions that calls made, by the types of the parameters.
    helpers: RefCell<BTreeMap<String, String>>,
}

/// The function that a closure stands in, and its place there.
type Source = (String, usize, usize);

impl Closure {
    /// Whether the closure from `source` is this one, or one that this one calls.
    fn runs(&self, source: &Source) -> bool {
        self.source == *source || self.wraps(source)
    }

    /// Whether this closure calls one from `source`.
    fn wraps(&self, source: &Source) -> bool {
        self.callees.values().any(|callee| match &callee.callback {
            Callback::Fn(_) => false,
            Callback::Closure { closure, .. } => closure.runs(source),
        })
    }
}

/// The type that an `impl` is for, and the name of its method, or the name of a function.
type Owner = (Option<String>, String);

struct Template {
    f: FnDef,
    /// The operations of the effects that the function uses.
    ops: Vec<(String, Sig)>,
}

/// The code of one function.
struct Scope<'t> {
    /// The function in the program that the code comes from.
    source: String,
    locals: Locals<'t>,
    callbacks: Callbacks,
}

struct Closures<'t> {
    types: &'t DeclaredTypes,
    dropped: &'t BTreeSet<String>,
    fns: BTreeSet<String>,
    templates: BTreeMap<Owner, Template>,
    /// The operations of each effect of the program.
    effects: BTreeMap<String, Vec<(String, Sig)>>,
    made: Vec<Rc<Closure>>,
    copies: BTreeMap<(Owner, Vec<CallbackId>), String>,
    /// The copies whose code is still the one of the template.
    open: Vec<(Option<String>, FnDef, Callbacks)>,
    done: Vec<(Option<String>, FnDef)>,
    /// How many steps of pipelines are a closure that runs in its loop.
    steps: usize,
    counter: usize,
}

/// The name of an operation of an effect in `Callbacks`. No variable has a `.` in its name.
fn op_name(effect: &str, op: &str) -> String {
    format!("{effect}.{op}")
}

pub(super) fn lower_closures(m: &mut Module, stats: &mut MonoStats) {
    let types = DeclaredTypes::of(m);
    let dropped = super::ergonomics::dropped_types(m);
    let mut effects = BTreeMap::new();
    let mut fns = BTreeSet::new();
    for item in &m.items {
        match item {
            Item::Effect(effect) => {
                let op = |op: &EffectOpDef| {
                    let params = op.params.iter().map(|p| p.ty.clone()).collect();
                    (op_name(&effect.name, &op.name), (params, op.ret_ty.clone()))
                };
                effects.insert(effect.name.clone(), effect.ops.iter().map(op).collect());
            }
            Item::Fn(f) => {
                fns.insert(f.name.clone());
            }
            _ => {}
        }
    }
    let mut pass = Closures {
        types: &types,
        dropped: &dropped,
        fns,
        templates: BTreeMap::new(),
        effects,
        made: Vec::new(),
        copies: BTreeMap::new(),
        open: Vec::new(),
        done: Vec::new(),
        steps: 0,
        counter: 0,
    };
    m.items.retain_mut(|item| match item {
        Item::Fn(f) => !pass.take_template(None, f),
        Item::Impl(im) => {
            let target = im.target_ty.clone();
            im.methods.retain(|f| !pass.take_template(Some(&target), f));
            true
        }
        _ => true,
    });
    for item in &mut m.items {
        match item {
            Item::Fn(f) => pass.body(None, f, Callbacks::new()),
            Item::Impl(im) => {
                for f in &mut im.methods {
                    pass.body(Some(&im.target_ty), f, Callbacks::new());
                }
            }
            Item::Test(t) => {
                let mut scope = pass.scope(format!("test {}", t.name), Callbacks::new());
                pass.block(&mut t.body, &mut scope);
            }
            _ => {}
        }
    }
    while let Some((target, mut f, callbacks)) = pass.open.pop() {
        pass.body(target.as_deref(), &mut f, callbacks);
        pass.done.push((target, f));
    }
    stats.closures_inlined = pass.made.len() + pass.steps;
    stats.effect_handlers_inlined = pass.handler_functions();
    for (target, f) in pass.done {
        let Some(target) = target else {
            m.items.push(Item::Fn(f));
            continue;
        };
        let of_target = m.items.iter_mut().find_map(|item| match item {
            Item::Impl(im) if im.target_ty == target => Some(im),
            _ => None,
        });
        if let Some(im) = of_target {
            im.methods.push(f);
        }
    }
}

impl<'t> Closures<'t> {
    fn next(&mut self) -> usize {
        self.counter += 1;
        self.counter
    }

    /// How many functions were an arm of a `handle`.
    fn handler_functions(&self) -> usize {
        let is_arm = |closure: &&Rc<Closure>| closure.source.0.ends_with(HANDLER);
        let arms = self.made.iter().filter(is_arm);
        arms.map(|closure| closure.helpers.borrow().len()).sum()
    }

    /// Keeps `f` as a template, if calls give callbacks to it.
    fn take_template(&mut self, target: Option<&str>, f: &FnDef) -> bool {
        let used = f.uses.iter().filter_map(|name| self.effects.get(name));
        let ops: Vec<_> = used.flatten().cloned().collect();
        let gets_callback = f.params.iter().any(|p| p.ty.parse_fn_type().is_some());
        if ops.is_empty() && !gets_callback {
            return false;
        }
        let owner = (target.map(str::to_string), f.name.clone());
        self.templates.insert(owner, Template { f: f.clone(), ops });
        true
    }

    fn scope(&self, source: String, callbacks: Callbacks) -> Scope<'t> {
        let mut scope = Scope {
            source,
            locals: Locals::new(self.types, self.dropped),
            callbacks: Callbacks::new(),
        };
        for (name, callback) in callbacks {
            scope.bind_callback(name, callback);
        }
        scope
    }

    /// Lowers the body of `f`, which gets `callbacks`.
    fn body(&mut self, target: Option<&str>, f: &mut FnDef, callbacks: Callbacks) {
        let source = f.name.split(COPY).next().unwrap_or(&f.name);
        let mut scope = self.scope(format!("{}.{source}", target.unwrap_or("")), callbacks);
        for p in &f.params {
            let ty = match target {
                Some(target) if p.name == "self" => TypeExpr::Named(target.to_string()),
                _ => p.ty.clone(),
            };
            scope.locals.vars.insert(p.name.clone(), Some(ty));
        }
        self.block(&mut f.body, &mut scope);
    }

    // What a closure is.

    /// The closure with this `body`, which stands in `scope`, and the names of what it captures.
    fn closure(
        &mut self,
        params: &[String],
        body: &Expr,
        source: Source,
        scope: &Scope<'_>,
    ) -> Rc<Closure> {
        let callees = self.callees_of(params, body, scope);
        let mut used = free_vars(params, body);
        used.retain(|name| {
            scope.locals.vars.contains_key(name) && !scope.callbacks.contains_key(name)
        });
        used.extend(callees.values().flat_map(|f| f.callback.kept().to_vec()));
        let ty_of = |name: &String| scope.locals.vars.get(name).cloned().flatten();
        let captures: Vec<_> = used.iter().map(|v| (v.clone(), ty_of(v))).collect();
        let is_same = |made: &&Rc<Closure>| {
            let ids = |callbacks: &Callbacks| -> Vec<_> {
                let id = |(name, f): (&String, &Named)| (name.clone(), f.callback.id());
                callbacks.iter().map(id).collect()
            };
            made.source == source
                && made.params == params
                && made.captures == captures
                && ids(&made.callees) == ids(&callees)
                && made.body == *body
        };
        if let Some(made) = self.made.iter().find(is_same) {
            return made.clone();
        }
        let callee_changes = callees.values().any(|callee| match &callee.callback {
            Callback::Fn(_) => false,
            Callback::Closure { closure, .. } => closure.changes,
        });
        let mut changed = LastChanges::default();
        collect_expr_mutated_vars(body, &mut changed);
        let closure = Rc::new(Closure {
            id: self.made.len(),
            source,
            params: params.to_vec(),
            body: body.clone(),
            captures,
            changes: callee_changes || !changed.in_place.is_empty(),
            callees,
            helpers: RefCell::default(),
        });
        self.made.push(closure.clone());
        closure
    }

    /// The callbacks of `scope` that the closure with these `params` and this `body` can run.
    fn callees_of(&self, params: &[String], body: &Expr, scope: &Scope<'_>) -> Callbacks {
        let mut names = BTreeSet::new();
        let templates_of = |called: &str, is_method: bool| -> Vec<String> {
            let named = self
                .templates
                .iter()
                .filter(|((target, name), _)| name == called && target.is_some() == is_method);
            let ops = named.flat_map(|(_, template)| &template.ops);
            ops.map(|(op, _)| op.clone()).collect()
        };
        let mut body = body.clone().in_block(Vec::new());
        expr_parts(&mut body, &mut |part| {
            let Part::Block(block) = part else { return };
            each_expr(block, &mut |e| {
                match e {
                    Expr::Var(name, _) => {
                        names.insert(name.clone());
                    }
                    Expr::Call { callee, .. } => {
                        names.extend(templates_of(callee, false));
                        names.insert(callee.clone());
                    }
                    Expr::MethodCall {
                        receiver, method, ..
                    } => {
                        names.extend(templates_of(method, true));
                        names.insert(op_name(receiver, method));
                    }
                    Expr::MethodCallExpr { method, .. } => names.extend(templates_of(method, true)),
                    _ => {}
                }
                true
            });
        });
        let is_free = |name: &&String| !params.contains(name);
        let found = names.iter().filter(is_free);
        found
            .filter_map(|name| Some((name.clone(), scope.callbacks.get(name)?.clone())))
            .collect()
    }

    /// The parameter of a function that was a closure for a captured variable. If the closure
    /// `changes` a value in place, that can be a container that the variable stands for or has in
    /// it. Then the parameter is `mut`, so that the passes after this one see it in the call.
    fn capture(&self, name: &str, ty: &TypeExpr, changes: bool, span: Span) -> Param {
        let has_container = matches!(
            self.types.resolve(ty),
            TypeExpr::Named(_) | TypeExpr::Typestate(..) | TypeExpr::Union(_)
        );
        let mode = if changes && has_container {
            ParamMode::Mut
        } else {
            ParamMode::Read
        };
        Param {
            mode,
            name: name.to_string(),
            ty: ty.clone(),
            span,
        }
    }

    /// The parameters for what `closure` captures, or why it cannot be called.
    fn captures(&self, closure: &Closure, span: Span) -> Result<Vec<Param>, String> {
        let capture = |(name, ty): &(String, Option<TypeExpr>)| match ty {
            Some(ty) => Ok(self.capture(name, ty, closure.changes, span)),
            None => Err(format!(
                "the closure uses `{name}`, and the type of that is not known; give the variable \
                 a type"
            )),
        };
        closure.captures.iter().map(capture).collect()
    }

    /// The function that runs `closure` for a callback with the type `sig`.
    fn helper_of(&mut self, closure: &Closure, sig: &Sig, span: Span) -> Result<String, String> {
        let shown: Vec<_> = sig
            .0
            .iter()
            .chain([&sig.1])
            .map(TypeExpr::display)
            .collect();
        let shown = shown.join(",");
        if let Some(name) = closure.helpers.borrow().get(&shown) {
            return Ok(name.clone());
        }
        let mut params = self.captures(closure, span)?;
        let name = format!("{CLOSURE_HELPER}{}", self.next());
        closure.helpers.borrow_mut().insert(shown, name.clone());
        let mut scope = self.closure_scope(closure, &sig.0);
        for (name, ty) in closure.params.iter().zip(&sig.0) {
            params.push(Param {
                mode: ParamMode::Read,
                name: name.clone(),
                ty: ty.clone(),
                span,
            });
        }
        let mut body = closure.body.clone();
        self.expr(&mut body, &mut scope);
        // A closure gives another value to its own variables only, and these are copies of the ones
        // that it captured.
        let by_reference = params.iter().filter(|p| p.mode == ParamMode::Mut);
        let own = |p: &Param| Stmt::Let {
            mutable: true,
            name: p.name.clone(),
            ty: Some(p.ty.clone()),
            value: Expr::Var(p.name.clone(), span),
            span,
        };
        let body = Block {
            stmts: by_reference.map(own).collect(),
            tail: Some(Box::new(body)),
            span,
        };
        let f = FnDef {
            tier: Tier::Shared,
            reactive: false,
            memo: false,
            fast_math: false,
            is_priv: false,
            origin_module: None,
            name: name.clone(),
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            params,
            ret_ty: sig.1.clone(),
            uses: Vec::new(),
            fails: Vec::new(),
            requires: Vec::new(),
            ensures_bind: None,
            ensures: Vec::new(),
            decreases: None,
            body,
            span,
        };
        self.done.push((None, f));
        Ok(name)
    }

    /// The scope of the body of `closure`, for parameters of the types `tys`.
    fn closure_scope(&self, closure: &Closure, tys: &[TypeExpr]) -> Scope<'t> {
        let mut scope = self.scope(closure.source.0.clone(), closure.callees.clone());
        for (name, ty) in &closure.captures {
            scope.locals.vars.insert(name.clone(), ty.clone());
        }
        for (name, ty) in closure.params.iter().zip(tys) {
            scope.locals.vars.insert(name.clone(), Some(ty.clone()));
        }
        scope
    }

    /// What the callback `name` is, if the scope has one or the module has a function with it.
    fn named(&self, name: &str, scope: &Scope<'_>) -> Option<Named> {
        if let Some(found) = scope.callbacks.get(name) {
            return Some(found.clone());
        }
        let is_fn = self.fns.contains(name) && !scope.locals.vars.contains_key(name);
        is_fn.then(|| Named {
            callback: Callback::Fn(name.to_string()),
            ty: None,
            sig: None,
        })
    }

    /// Variables that hold the values of `captures` while `changes` come after `at`. A closure
    /// reads them where it is made, but a function gets them where the closure is called. So a
    /// variable that changes until then has its value in another one. The drop pass frees nothing
    /// that has two names, so the other variables stay as they are.
    fn keep_captures(
        &mut self,
        closure: &Closure,
        (at, changes): (usize, &LastChanges),
        span: Span,
        scope: &mut Scope<'_>,
        out: &mut Vec<Stmt>,
    ) -> Vec<String> {
        let mut kept = Vec::new();
        for (captured, ty) in &closure.captures {
            let in_place = !(ty.as_ref()).is_some_and(|ty| self.types.is_container(ty));
            if !changes.after(at, captured, in_place) {
                kept.push(captured.clone());
                continue;
            }
            let name = format!("$captured_{}", self.next());
            scope.locals.vars.insert(name.clone(), ty.clone());
            out.push(Stmt::Let {
                mutable: false,
                name: name.clone(),
                ty: ty.clone(),
                value: Expr::Var(captured.clone(), span),
                span,
            });
            kept.push(name);
        }
        kept
    }

    // Calls.

    /// A call of `callback`, which has the type `sig`, with `args`.
    fn call(
        &mut self,
        callback: &Callback,
        sig: &Sig,
        mut args: Vec<CallArg>,
        span: Span,
    ) -> Result<Expr, String> {
        let callee = match callback {
            Callback::Fn(name) => name.clone(),
            Callback::Closure { closure, kept } => {
                let captures = self.captures(closure, span)?;
                let captured = kept.iter().zip(captures).map(|(name, p)| CallArg {
                    mode: p.mode,
                    ..CallArg::read(Expr::Var(name.clone(), span))
                });
                args.splice(0..0, captured);
                self.helper_of(closure, sig, span)?
            }
        };
        Ok(Expr::Call { callee, args, span })
    }

    /// The type of a callback in a variable for arguments of the types `args`.
    fn sig_for(&self, named: &Named, args: Vec<Option<TypeExpr>>) -> Result<Sig, String> {
        if let Some(sig) = &named.sig {
            return Ok(sig.clone());
        }
        let Callback::Closure { closure, .. } = &named.callback else {
            return Ok((Vec::new(), TypeExpr::Unit));
        };
        let Some(tys) = args.into_iter().collect::<Option<Vec<_>>>() else {
            return Err(
                "the type of an argument is not known; put the argument in a variable \
                        with a type first"
                    .into(),
            );
        };
        let tys: Vec<_> = tys.iter().map(|ty| self.variable_ty(ty)).collect();
        let ret = self
            .closure_scope(closure, &tys)
            .locals
            .ty_of(&closure.body);
        let Some(ret) = ret else {
            return Err("the type that the closure returns is not known".into());
        };
        let ret = self.variable_ty(&ret);
        Ok((tys, ret))
    }

    /// The type of a variable that holds a value of type `ty`, which can get another variant.
    fn variable_ty(&self, ty: &TypeExpr) -> TypeExpr {
        match self.types.resolve(ty) {
            TypeExpr::Typestate(name, variant) if self.types.is_variant(name, variant) => {
                TypeExpr::Named(name.clone())
            }
            ty => ty.clone(),
        }
    }

    /// A call of the template `owner` with `args`. The result has the name of the copy for these
    /// callbacks and the arguments of the call. `first` gets the first `early` arguments.
    fn call_template(
        &mut self,
        owner: &Owner,
        (args, early): (&mut Vec<CallArg>, usize),
        span: Span,
        scope: &mut Scope<'_>,
        first: &mut Vec<Stmt>,
    ) -> Result<String, String> {
        let template = &self.templates[owner];
        let has_self = (template.f.params.first()).is_some_and(|p| p.name == "self");
        let params = template.f.params[usize::from(has_self && owner.0.is_some())..].to_vec();
        let ops = template.ops.clone();
        if params.len() != args.len() {
            return Err("the number of arguments is wrong".into());
        }
        let mut ids = Vec::new();
        let mut callbacks = Callbacks::new();
        let mut new_params = Vec::new();
        let mut new_args = Vec::new();
        // The closures of the call read what they capture before a later argument changes it.
        for (nth, p) in params.iter().enumerate() {
            let (arg, later) = args[nth..]
                .split_first_mut()
                .expect("one for each parameter");
            let Some(sig) = p.ty.parse_fn_type() else {
                if nth < early && arg.mode != ParamMode::Mut {
                    self.expr(&mut arg.expr, scope);
                    let counter = &mut self.counter;
                    scope.locals.bind_operand(&mut arg.expr, counter, first);
                }
                continue;
            };
            let callback = match &arg.expr {
                Expr::Var(name, _) => self.named(name, scope).map(|named| named.callback),
                Expr::Closure {
                    params,
                    body,
                    span: at,
                } => {
                    let source = (scope.source.clone(), at.start, at.end);
                    let closure = self.closure(params, body, source, scope);
                    let later = LastChanges::later(later.iter().map(|a| &a.expr));
                    let kept = self.keep_captures(&closure, (0, &later), span, scope, first);
                    Some(Callback::Closure { closure, kept })
                }
                _ => None,
            };
            let Some(callback) = callback else {
                return Err(format!(
                    "`{}` must be a closure, or the name of a closure or a function",
                    p.name
                ));
            };
            callbacks.insert(
                p.name.clone(),
                Named {
                    callback,
                    ty: Some(p.ty.clone()),
                    sig: Some(sig),
                },
            );
        }
        for (op, sig) in ops {
            let Some(named) = scope.callbacks.get(&op) else {
                return Err(format!("nothing handles `{op}`"));
            };
            let named = Named {
                sig: Some(sig),
                ..named.clone()
            };
            callbacks.insert(op, named);
        }
        // What a closure captured stands where the closure stood.
        let mut captured = |name: &str, params: &mut Vec<Param>, args: &mut Vec<CallArg>| {
            let Some(named) = callbacks.get_mut(name) else {
                return Ok(());
            };
            ids.push(named.callback.id());
            let Callback::Closure { closure, kept } = &mut named.callback else {
                return Ok(());
            };
            if closure.wraps(&closure.source) {
                return Err(
                    "each call gives a new closure around the one that it got to the next \
                            call, and there is no last one"
                        .to_string(),
                );
            }
            for (nth, (p, kept)) in (self.captures(closure, span)?.into_iter())
                .zip(kept)
                .enumerate()
            {
                let param = format!("$callback_{name}_{nth}").replace('.', "_");
                args.push(CallArg {
                    mode: p.mode,
                    ..CallArg::read(Expr::Var(std::mem::replace(kept, param.clone()), span))
                });
                params.push(Param { name: param, ..p });
            }
            Ok(())
        };
        for (p, arg) in params.iter().zip(args.drain(..)) {
            if p.ty.parse_fn_type().is_some() {
                captured(&p.name, &mut new_params, &mut new_args)?;
            } else {
                new_params.push(p.clone());
                new_args.push(arg);
            }
        }
        let ops = self.templates[owner].ops.iter();
        for (op, _) in ops {
            captured(op, &mut new_params, &mut new_args)?;
        }
        *args = new_args;
        let key = (owner.clone(), ids);
        if let Some(name) = self.copies.get(&key) {
            return Ok(name.clone());
        }
        let mut f = self.templates[owner].f.clone();
        f.name = format!("{}{COPY}{}", f.name, self.next());
        f.uses.retain(|used| !self.effects.contains_key(used));
        if has_self && owner.0.is_some() {
            new_params.insert(0, f.params.swap_remove(0));
        }
        f.params = new_params;
        self.copies.insert(key, f.name.clone());
        let name = f.name.clone();
        self.open.push((owner.0.clone(), f, callbacks));
        Ok(name)
    }

    /// The template that a method call runs.
    fn method_template(
        &self,
        receiver: &str,
        ty: Option<&TypeExpr>,
        method: &str,
    ) -> Option<Owner> {
        let of = |target: &str| {
            let owner = (Some(target.to_string()), method.to_string());
            self.templates.contains_key(&owner).then_some(owner)
        };
        let of_value = match ty.map(|ty| self.types.resolve(ty)) {
            Some(TypeExpr::Named(name) | TypeExpr::Typestate(name, _)) => of(name),
            _ => None,
        };
        of_value.or_else(|| of(receiver))
    }

    // The walk over the code.

    fn block(&mut self, b: &mut Block, scope: &mut Scope<'_>) {
        let changes = LastChanges::of(b);
        let mut stmts = Vec::with_capacity(b.stmts.len());
        for (at, mut stmt) in std::mem::take(&mut b.stmts).into_iter().enumerate() {
            if let Stmt::Let {
                name, ty, value, ..
            } = &stmt
            {
                let callback = match value {
                    Expr::Closure { params, body, span } => {
                        let source = (scope.source.clone(), span.start, span.end);
                        let closure = self.closure(params, body, source, scope);
                        let changes = (at, &changes);
                        let kept = self.keep_captures(&closure, changes, *span, scope, &mut stmts);
                        Some(Named {
                            callback: Callback::Closure { closure, kept },
                            ty: scope.locals.ty_of(value),
                            sig: None,
                        })
                    }
                    Expr::Var(name, _) => self.named(name, scope),
                    _ => None,
                };
                if let Some(mut callback) = callback {
                    if let Some(sig) = ty.as_ref().and_then(TypeExpr::parse_fn_type) {
                        callback.sig = Some(sig);
                    }
                    scope.bind_callback(name.clone(), callback);
                    continue;
                }
            }
            self.stmt(&mut stmt, scope);
            stmts.push(stmt);
        }
        b.stmts = stmts;
        if let Some(tail) = &mut b.tail {
            self.expr(tail, scope);
        }
    }

    fn stmt(&mut self, stmt: &mut Stmt, scope: &mut Scope<'_>) {
        let bound = match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let ty = ty.clone().or_else(|| scope.locals.ty_of(value));
                let ty = ty.map(|ty| match value {
                    Expr::VariantLit { .. } => self.variable_ty(&ty),
                    _ => ty,
                });
                Some((name.clone(), ty))
            }
            Stmt::ForRange {
                var, start, end, ..
            }
            | Stmt::ParFor {
                var, start, end, ..
            } => Some((var.clone(), Some(scope.locals.range_ty(start, end)))),
            Stmt::ForIn { var, iter, .. } => Some((var.clone(), scope.locals.elem_ty(iter))),
            _ => None,
        };
        // Names are unique, so a variable can already have its type in the code before it.
        if let Some((name, ty)) = bound {
            scope.locals.vars.insert(name, ty);
        }
        crate::opt::walk::stmt_parts(stmt, &mut |part| self.part(part, scope));
    }

    fn part(&mut self, part: Part<'_>, scope: &mut Scope<'_>) {
        match part {
            Part::Expr(e) => self.expr(e, scope),
            Part::Block(b) => self.block(b, scope),
        }
    }

    fn args(&mut self, args: &mut [CallArg], scope: &mut Scope<'_>) {
        for a in args {
            self.expr(&mut a.expr, scope);
        }
    }

    fn expr(&mut self, e: &mut Expr, scope: &mut Scope<'_>) {
        let span = e.span();
        match e {
            Expr::Call { callee, args, .. } => {
                let named = scope.callbacks.get(callee).cloned();
                let sig = named.as_ref().map(|named| {
                    let tys = args.iter().map(|a| scope.locals.ty_of(&a.expr)).collect();
                    self.sig_for(named, tys)
                });
                if let Some(Named {
                    callback: Callback::Fn(name),
                    ..
                }) = &named
                {
                    *callee = name.clone();
                } else if let (Some(named), Some(sig)) = (named, sig) {
                    self.args(args, scope);
                    let args = std::mem::take(args);
                    let call = sig.and_then(|sig| self.call(&named.callback, &sig, args, span));
                    *e = call.unwrap_or_else(|reason| refused(callee, &reason, span));
                    return;
                }
                let owner = (None, callee.clone());
                if self.templates.contains_key(&owner) {
                    self.template_call(e, &owner, scope);
                } else {
                    self.args(args, scope);
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let op = op_name(receiver, method);
                if let Some(named) = scope.callbacks.get(&op).cloned() {
                    self.args(args, scope);
                    let args = std::mem::take(args);
                    let call = self
                        .sig_for(&named, Vec::new())
                        .and_then(|sig| self.call(&named.callback, &sig, args, span));
                    *e = call.unwrap_or_else(|reason| refused(&op, &reason, span));
                    return;
                }
                let ty = scope.locals.vars.get(receiver).cloned().flatten();
                if let Some(owner) = self.method_template(receiver, ty.as_ref(), method) {
                    self.template_call(e, &owner, scope);
                } else if !self.stage(e, ty.as_ref(), scope) {
                    self.parts(e, scope);
                }
            }
            Expr::MethodCallExpr {
                receiver, method, ..
            } => {
                let ty = scope.locals.ty_of(receiver);
                if let Some(owner) = self.method_template("", ty.as_ref(), method) {
                    self.template_call(e, &owner, scope);
                } else if !self.stage(e, ty.as_ref(), scope) {
                    self.parts(e, scope);
                }
            }
            Expr::Handle { .. } => self.handle(e, scope),
            Expr::Var(name, _) if scope.callbacks.contains_key(name) => {
                *e = refused(name, "a closure is only a callee or an argument", span);
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                for arm in arms.iter() {
                    scope.locals.bind_pattern(&arm.pattern, scrutinee);
                }
                self.parts(e, scope);
            }
            _ => self.parts(e, scope),
        }
    }

    fn parts(&mut self, e: &mut Expr, scope: &mut Scope<'_>) {
        expr_parts(e, &mut |part| self.part(part, scope));
    }

    /// Lowers `call`, a call of the template `owner`.
    fn template_call(&mut self, call: &mut Expr, owner: &Owner, scope: &mut Scope<'_>) {
        let span = call.span();
        let mut first = Vec::new();
        let (name, args) = match call {
            Expr::Call { callee, args, .. } => (callee, args),
            Expr::MethodCall { method, args, .. } => (method, args),
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                self.expr(receiver, scope);
                if early_args(args) > 0 && !is_place(receiver) {
                    let counter = &mut self.counter;
                    scope.locals.bind_operand(receiver, counter, &mut first);
                }
                (method, args)
            }
            _ => return,
        };
        let early = early_args(args);
        match self.call_template(owner, (args, early), span, scope, &mut first) {
            Ok(copy) => {
                *name = copy;
                self.args(args, scope);
                if !first.is_empty() {
                    let unit = Expr::UnitLit(span);
                    *call = std::mem::replace(call, unit).in_block(first);
                }
            }
            Err(reason) => *call = refused(name, &reason, span),
        }
    }

    /// Lowers `e`, if it is a stage of a pipeline on a value of type `ty`. The loop for the
    /// pipeline runs the body of its closure in place.
    fn stage(&mut self, e: &mut Expr, ty: Option<&TypeExpr>, scope: &mut Scope<'_>) -> bool {
        let result = scope.locals.ty_of(e);
        let (receiver, method, args) = match e {
            Expr::MethodCall { method, args, .. } => (None, method, args),
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => (Some(receiver), method, args),
            _ => return false,
        };
        let elem = ty.and_then(|ty| pipeline_elem_ty(self.types.resolve(ty)));
        let Some(elem) = elem.filter(|_| is_pipeline_method(method)) else {
            return false;
        };
        let tys = match (method.as_str(), result) {
            ("fold", Some(acc)) => vec![acc, elem],
            ("fold", None) => return false,
            _ => vec![elem],
        };
        if let Some(receiver) = receiver {
            self.expr(receiver, scope);
        }
        for a in args {
            match &a.expr {
                Expr::Closure { .. } | Expr::Var(..) => self.step(&mut a.expr, &tys, scope),
                _ => self.expr(&mut a.expr, scope),
            }
        }
        true
    }

    /// Lowers `step`, which a pipeline runs on values of the types `tys`.
    fn step(&mut self, step: &mut Expr, tys: &[TypeExpr], scope: &mut Scope<'_>) {
        let span = step.span();
        let named = match step {
            Expr::Var(name, _) => self.named(name, scope),
            Expr::Closure { params, body, .. } if needs_function(params, body) => {
                let source = (scope.source.clone(), span.start, span.end);
                let closure = self.closure(params, body, source, scope);
                let kept = closure.captures.iter().map(|(name, _)| name.clone());
                let kept = kept.collect();
                Some(Named {
                    callback: Callback::Closure { closure, kept },
                    ty: None,
                    sig: None,
                })
            }
            _ => None,
        };
        let Some(named) = named else {
            if let Expr::Closure { params, body, .. } = step {
                self.steps += 1;
                for (name, ty) in params.iter().zip(tys) {
                    scope.locals.vars.insert(name.clone(), Some(ty.clone()));
                }
                self.expr(body, scope);
            }
            return;
        };
        let id = self.next();
        let params: Vec<_> = (0..tys.len())
            .map(|nth| format!("$step_{id}_{nth}"))
            .collect();
        for (name, ty) in params.iter().zip(tys) {
            scope.locals.vars.insert(name.clone(), Some(ty.clone()));
        }
        let args = params
            .iter()
            .map(|p| CallArg::read(Expr::Var(p.clone(), span)));
        let args: Vec<_> = args.collect();
        let call = match &named.callback {
            Callback::Fn(callee) => {
                let callee = callee.clone();
                let mut call = Expr::Call { callee, args, span };
                self.expr(&mut call, scope);
                Ok(call)
            }
            callback => {
                let tys = tys.iter().cloned().map(Some).collect();
                let sig = self.sig_for(&named, tys);
                sig.and_then(|sig| self.call(callback, &sig, args, span))
            }
        };
        let body = call.unwrap_or_else(|reason| refused("the closure", &reason, span));
        *step = Expr::Closure {
            params,
            body: Box::new(body),
            span,
        };
    }

    /// Lowers `e`, a `handle`, to its body, whose operations call the arms.
    fn handle(&mut self, e: &mut Expr, scope: &mut Scope<'_>) {
        let Expr::Handle {
            body,
            effect,
            arms,
            span,
        } = e
        else {
            return;
        };
        let span = *span;
        let changes = LastChanges::later([&**body]);
        let mut first = Vec::new();
        let mut handlers = Vec::new();
        for arm in arms.iter() {
            let source = format!("{}{HANDLER}", scope.source);
            let source = (source, arm.span.start, arm.span.end);
            let closure = self.closure(&arm.params, &arm.body, source, scope);
            let kept = self.keep_captures(&closure, (0, &changes), span, scope, &mut first);
            let op = op_name(effect, &arm.op_name);
            let ops = self.effects.get(effect).into_iter().flatten();
            let sig = ops.clone().find(|(name, _)| *name == op);
            let named = Named {
                callback: Callback::Closure { closure, kept },
                ty: None,
                sig: sig.map(|(_, sig)| sig.clone()),
            };
            handlers.push((op, named));
        }
        let outer = scope.callbacks.clone();
        scope.callbacks.extend(handlers);
        self.expr(body, scope);
        scope.callbacks = outer;
        let body = std::mem::replace(&mut **body, Expr::UnitLit(span));
        *e = if first.is_empty() {
            body
        } else {
            body.in_block(first)
        };
    }
}

/// The end of the name of a function in the `Source` of an arm of a `handle` in it.
const HANDLER: &str = " handler";

/// What stands between the name of a template and the number of a copy.
const COPY: &str = "$copy_";

impl Scope<'_> {
    fn bind_callback(&mut self, name: String, callback: Named) {
        if !name.contains('.') {
            self.locals.vars.insert(name.clone(), callback.ty.clone());
        }
        self.callbacks.insert(name, callback);
    }
}

/// How many of `args` run before one of them changes what a closure before it reads.
fn early_args(args: &[CallArg]) -> usize {
    let is_early = |&nth: &usize| {
        let Expr::Closure { params, body, .. } = &args[nth].expr else {
            return false;
        };
        let mut changed = BTreeSet::new();
        for a in &args[nth + 1..] {
            collect_expr_mutated_vars(&a.expr, &mut changed);
        }
        !changed.is_disjoint(&free_vars(params, body))
    };
    (0..args.len()).rfind(is_early).map_or(0, |nth| nth + 1)
}

/// Whether the closure with these `params` and this `body` cannot run in the place of a call: it
/// has a `return` of its own, or gives another value to a variable that it captured.
pub(super) fn needs_function(params: &[String], body: &Expr) -> bool {
    let mut block = Block {
        stmts: Vec::new(),
        tail: Some(Box::new(body.clone())),
        span: body.span(),
    };
    let mut changes = LastChanges::default();
    collect_loop_mutated_vars(&block, &mut changes);
    let captured = free_vars(params, body);
    if captured
        .iter()
        .any(|name| changes.rebound.contains_key(name))
    {
        return true;
    }
    has_return(&mut block)
}

fn has_return(b: &mut Block) -> bool {
    let mut found = false;
    for stmt in &mut b.stmts {
        found |= matches!(stmt, Stmt::Return { .. });
        crate::opt::walk::stmt_parts(stmt, &mut |part| found |= returns(part));
    }
    if let Some(tail) = &mut b.tail {
        found |= returns(Part::Expr(tail));
    }
    found
}

fn returns(part: Part<'_>) -> bool {
    match part {
        Part::Block(b) => has_return(b),
        Part::Expr(Expr::Closure { .. }) => false,
        Part::Expr(e) => {
            let mut found = false;
            expr_parts(e, &mut |part| found |= returns(part));
            found
        }
    }
}
