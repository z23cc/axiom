//! The two parts of a program. The server part is what its `@server` functions, its tables and
//! `main` reach, and the client part is what its `@client` functions reach. Each `@server` block in
//! the client part becomes a call of an endpoint, and a function of the server runs the block.
//!
//! What JavaScript can read is public, so a type with a `Secret` in it cannot be in the client part.

use super::RpcEndpoint;
use crate::ast::*;
use crate::durable_sqlite::{Codec, column_codec};
use crate::fmt;
use crate::opt::generic_fns::{Env, lookup};
use crate::opt::generic_types::subst_type_expr;
use crate::opt::scoped::ScopedWalk;
use crate::sha256::sha256_hex;
use crate::stdlib::with_referenced_stdlib;
use crate::verify::expr_ty::{DeclaredTypes, base_name, hides_fn};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) struct Part {
    pub items: Vec<Item>,
    /// The endpoints that this part calls, and the server function of each one.
    pub endpoints: Vec<RpcEndpoint>,
    pub handlers: Vec<FnDef>,
}

/// What `tier` runs of `m`.
pub(super) fn part(m: &Module, tier: Tier) -> Result<Part, String> {
    let linked = with_referenced_stdlib(m);
    // The standard library comes after the items of the program. Code generation links it again.
    let own = &linked.items[..m.items.len()];
    let mut pass = PartPass::new(own, tier, DeclaredTypes::of(&linked));
    for item in own {
        match item {
            Item::Fn(f) if f.tier == tier || (tier == Tier::Server && f.name == "main") => {
                pass.waiting.push_back(&f.name);
            }
            Item::Table(t) if tier == Tier::Server && t.tier != Tier::Client => {
                pass.current.name = t.name.clone();
                pass.use_item(&t.name, t.span);
            }
            _ => {}
        }
    }

    let mut functions = BTreeMap::new();
    let mut methods = BTreeMap::new();
    loop {
        while let Some(name) = pass.waiting.pop_front() {
            if !functions.contains_key(name) {
                let f = pass.visit(pass.fns[name], name)?;
                functions.insert(name, f);
            }
        }
        // An `impl` without methods names types too.
        for item in own {
            if let Item::Impl(im) = item
                && pass.has_all_of(im)
            {
                pass.use_type(&TypeExpr::parse(&im.target_ty), im.span);
            }
        }
        if !pass.waiting.is_empty() {
            continue;
        }
        // A method can call functions, and other methods.
        let next =
            methods_of(own).find(|(at, im, f)| !methods.contains_key(at) && pass.may_run(im, f));
        let Some((at, im, f)) = next else {
            break;
        };
        pass.use_item(base_name(&im.trait_name), im.span);
        let name = format!("{}.{}", im.target_ty, f.name);
        let f = pass.visit(f, &name)?;
        methods.insert(at, f);
    }
    if let Some(error) = pass.error {
        return Err(error);
    }

    let mut items = Vec::new();
    for (nth, item) in own.iter().enumerate() {
        match item {
            Item::Fn(f) => items.extend(functions.remove(f.name.as_str()).map(Item::Fn)),
            Item::Impl(im) => {
                let of_impl = methods.range((nth, 0)..(nth + 1, 0));
                let kept: Vec<_> = of_impl.map(|(_, f)| f.clone()).collect();
                if !kept.is_empty() || pass.has_all_of(im) {
                    items.push(Item::Impl(ImplDef {
                        methods: kept,
                        ..im.clone()
                    }));
                }
            }
            _ => {
                let used = other_name(item).is_some_and(|name| pass.used.contains(name));
                if used && pass.has(item) {
                    items.push(item.clone());
                }
            }
        }
    }
    Ok(Part {
        items,
        endpoints: pass.endpoints,
        handlers: pass.handlers,
    })
}

/// The name of an item that is not a function, an `impl` or a test.
fn other_name(item: &Item) -> Option<&str> {
    Some(match item {
        Item::Struct(s) => &s.name,
        Item::Typestate(t) => &t.name,
        Item::TypeAlias(a) => &a.name,
        Item::Effect(e) => &e.name,
        Item::Trait(t) => &t.name,
        Item::Table(t) => &t.name,
        Item::ExternFn(f) => &f.name,
        Item::Fn(_) | Item::Impl(_) | Item::Test(_) => return None,
    })
}

/// `Option` and `Point` of `Option<Point>`.
fn words(ty: &str) -> impl Iterator<Item = &str> {
    let words = ty.split(|c: char| !c.is_alphanumeric() && c != '_');
    words.filter(|word| !word.is_empty())
}

struct PartPass<'m> {
    /// `Client` or `Server`.
    tier: Tier,
    types: DeclaredTypes,
    fns: BTreeMap<&'m str, &'m FnDef>,
    others: BTreeMap<&'m str, &'m Item>,
    /// The name of each method, after the type that has it.
    methods: BTreeSet<(&'m str, &'m str)>,
    /// Functions that this part calls or names.
    waiting: VecDeque<&'m str>,
    /// The names of the methods that this part calls.
    called_methods: BTreeSet<String>,
    /// The names of `others` that this part uses, and every other word in its types.
    used: BTreeSet<String>,
    endpoints: Vec<RpcEndpoint>,
    handlers: Vec<FnDef>,
    current: Current,
    error: Option<String>,
}

/// The function that the pass is in.
#[derive(Default)]
struct Current {
    name: String,
    params: Vec<String>,
    requires: Vec<Expr>,
    /// The variables in `requires`.
    required: BTreeSet<String>,
    uses: Vec<String>,
    fails: Vec<String>,
    origin_module: Option<String>,
    bound: BTreeSet<String>,
    /// The names that got another value or another meaning after the function started.
    changed: BTreeSet<String>,
    blocks: Vec<Span>,
    /// The last place that the pass looked at.
    at: Span,
}

/// The place of an `impl` in the module, and of a method in it.
type MethodAt = (usize, usize);

fn methods_of(own: &[Item]) -> impl Iterator<Item = (MethodAt, &ImplDef, &FnDef)> {
    let impls = own.iter().enumerate().filter_map(|(nth, item)| match item {
        Item::Impl(im) => Some((nth, im)),
        _ => None,
    });
    impls.flat_map(|(nth, im)| {
        let methods = im.methods.iter().enumerate();
        methods.map(move |(at, f)| ((nth, at), im, f))
    })
}

impl<'m> PartPass<'m> {
    fn new(own: &'m [Item], tier: Tier, types: DeclaredTypes) -> Self {
        let fns = own.iter().filter_map(|item| match item {
            Item::Fn(f) => Some((f.name.as_str(), f)),
            _ => None,
        });
        let methods = methods_of(own).map(|(_, im, f)| (base_name(&im.target_ty), f.name.as_str()));
        PartPass {
            tier,
            types,
            fns: fns.collect(),
            others: (own
                .iter()
                .filter_map(|item| Some((other_name(item)?, item))))
            .collect(),
            methods: methods.collect(),
            waiting: VecDeque::new(),
            called_methods: BTreeSet::new(),
            used: BTreeSet::new(),
            endpoints: Vec::new(),
            handlers: Vec::new(),
            current: Current::default(),
            error: None,
        }
    }

    /// Whether `item` can be in this part. The other part has the tables that are not.
    fn has(&self, item: &Item) -> bool {
        match item {
            Item::Table(t) => (t.tier == Tier::Client) == (self.tier == Tier::Client),
            Item::ExternFn(_) => self.tier == Tier::Server,
            _ => true,
        }
    }

    /// Whether this part has a value that `im` is for.
    fn has_type(&self, im: &ImplDef) -> bool {
        // A type parameter hides an item with its name.
        let any = im.type_params.iter().map(|p| (p.clone(), TypeExpr::Unit));
        let target = subst_type_expr(&TypeExpr::parse(&im.target_ty), &any.collect());
        // A value of `Guard<Id>` can come from code that only has `Guard<u64>`.
        let target = self.types.expand(&target).display();
        // No check would find that a `drop` is missing, so `Guard` alone decides about it.
        let drops = im.methods.iter().any(|f| f.name == "drop");
        let mut words = words(&target).take(if drops { 1 } else { usize::MAX });
        words.all(|word| match word {
            // The client never has a `Secret`.
            "Secret" => self.tier == Tier::Server,
            // No code names the type of a literal, as in `5.show()`.
            _ => self.used.contains(word) || !self.others.contains_key(word),
        })
    }

    fn is_called(&self, f: &FnDef) -> bool {
        // The end of a scope calls `drop`.
        f.name == "drop" || self.called_methods.contains(&f.name)
    }

    /// Whether this part has all methods of `im`. The checks of the server part refuse a trait with
    /// a missing method, and look for the `impl` of a bound such as `T: Show`.
    fn has_all_of(&self, im: &ImplDef) -> bool {
        self.tier == Tier::Server
            && !im.trait_name.is_empty()
            && self.has_type(im)
            && (self.used.contains(base_name(&im.trait_name))
                || im.methods.iter().any(|f| self.is_called(f)))
    }

    fn may_run(&self, im: &ImplDef, f: &FnDef) -> bool {
        self.has_all_of(im) || (self.has_type(im) && self.is_called(f))
    }

    /// `f` as it is in this part.
    fn visit(&mut self, f: &FnDef, name: &str) -> Result<FnDef, String> {
        let mut f = f.clone();
        let mut required = BTreeSet::new();
        if self.tier == Tier::Client {
            // Nothing runs what is only for proofs.
            f.ensures_bind = None;
            f.ensures.clear();
            f.decreases = None;
            let params: Env = f.params.iter().map(|p| (p.name.clone(), None)).collect();
            let mut free = FreeNames::new(&self.types, &params);
            free.exprs(&mut f.requires.clone(), &Env::new());
            required = free.found;
        }
        self.current = Current {
            name: name.into(),
            required,
            params: f.params.iter().map(|p| p.name.clone()).collect(),
            requires: f.requires.clone(),
            uses: f.uses.clone(),
            fails: f.fails.clone(),
            origin_module: f.origin_module.clone(),
            at: f.span,
            ..Current::default()
        };
        self.use_type(&f.ret_ty, f.span);
        for name in f.uses.iter().chain(f.type_bounds.iter().map(|(_, of)| of)) {
            self.use_item(name, f.span);
        }
        self.function(&mut f);
        let Current {
            required,
            changed,
            blocks,
            ..
        } = &self.current;
        if let (Some(var), Some(block)) = (required.intersection(changed).next(), blocks.first()) {
            let reason = format!(
                "the server has to check the `requires` of this function, but `{var}` in it does not keep its first value. Use another variable for the new value"
            );
            self.refuse(*block, reason);
        }
        self.error.take().map_or(Ok(f), Err)
    }

    fn refuse(&mut self, at: Span, reason: impl std::fmt::Display) {
        let name = &self.current.name;
        self.error
            .get_or_insert_with(|| format!("{}:{}: `{name}`: {reason}", at.line, at.col));
    }

    fn use_type(&mut self, ty: &TypeExpr, at: Span) {
        let text = ty.display();
        for word in words(&text) {
            if word == "Secret" && self.tier == Tier::Client {
                self.refuse(
                    at,
                    "client code cannot use a type with a `Secret` in it, because everyone can read the client. Use the value in an `@server` block",
                );
            }
            self.use_item(word, at);
        }
    }

    /// Follows `name` to the types in its declaration.
    fn use_item(&mut self, name: &str, at: Span) {
        if !self.used.insert(name.into()) {
            return;
        }
        let Some(&item) = self.others.get(name) else {
            return;
        };
        if !self.has(item) {
            return;
        }
        let fields = |fields: &[FieldDef]| fields.iter().map(|f| f.ty.clone()).collect();
        let signature = |params: &[Param], ret: &TypeExpr| {
            let params = params.iter().map(|p| p.ty.clone());
            params.chain([ret.clone()]).collect::<Vec<_>>()
        };
        let types: Vec<TypeExpr> = match item {
            Item::Struct(s) => fields(&s.fields),
            Item::Table(t) => fields(&t.fields),
            Item::Typestate(t) => {
                let fields = t.variants.iter().flat_map(|v| &v.fields);
                fields.map(|f| f.ty.clone()).collect()
            }
            Item::TypeAlias(a) => {
                let env = Env::from([("self".into(), Some(a.base_ty.clone()))]);
                let of_alias = Current {
                    name: a.name.clone(),
                    ..Current::default()
                };
                let outer = std::mem::replace(&mut self.current, of_alias);
                self.expr(&mut a.predicate.clone(), &env);
                self.current = outer;
                vec![a.base_ty.clone()]
            }
            Item::Effect(e) => {
                let ops = e.ops.iter().map(|op| signature(&op.params, &op.ret_ty));
                ops.flatten().collect()
            }
            Item::Trait(t) => {
                let methods = t.methods.iter().map(|f| signature(&f.params, &f.ret_ty));
                methods.flatten().collect()
            }
            Item::ExternFn(f) => signature(&f.params, &f.ret_ty),
            Item::Fn(_) | Item::Impl(_) | Item::Test(_) => return,
        };
        for ty in types {
            self.use_type(&ty, at);
        }
    }

    /// Notes that this part has `name`, which is not a variable.
    fn use_name(&mut self, name: &str, at: Span) {
        if let Some((&name, &f)) = self.fns.get_key_value(name) {
            match (self.tier, f.tier) {
                (Tier::Client, Tier::Server) => self.refuse(
                    at,
                    format!("client code cannot call the `@server` function `{name}` outside an `@server` block"),
                ),
                (Tier::Server, Tier::Client) => self.refuse(
                    at,
                    format!("the server runs this code, so it cannot call the `@client` function `{name}`"),
                ),
                _ => self.waiting.push_back(name),
            }
            return;
        }
        match self.others.get(name) {
            Some(&item) if self.has(item) => {}
            Some(Item::Table(_)) if self.tier == Tier::Server => self.refuse(
                at,
                format!("the server runs this code, and the table `{name}` is only in the client"),
            ),
            Some(Item::Table(_)) => self.refuse(
                at,
                format!("the table `{name}` is on the server. Use it in an `@server` block"),
            ),
            Some(_) => self.refuse(
                at,
                format!(
                    "the `extern` function `{name}` is on the server. Call it in an `@server` block"
                ),
            ),
            None => {}
        }
        // `Vec<Point>.new()` names a type and its argument.
        self.use_type(&TypeExpr::Named(name.into()), at);
    }

    /// How a value of type `ty` goes from one side to the other.
    fn codec(&self, ty: &TypeExpr) -> Result<Codec, String> {
        let codec = column_codec(ty, &self.types)?;
        if let Codec::Key(table) = &codec
            && let Some(Item::Table(t)) = self.others.get(table.as_str())
            && t.tier == Tier::Client
        {
            return Err(format!("the table `{table}` is only in the client"));
        }
        Ok(codec)
    }

    /// Makes an endpoint that runs `body`, and returns the call of it.
    fn lift(
        &mut self,
        tier: Tier,
        body: &mut Block,
        span: Span,
        env: &Env,
    ) -> Result<Expr, String> {
        if tier != Tier::Server {
            return Err(format!(
                "a `{}` block cannot be in client code",
                tier.as_str()
            ));
        }
        let mut free = FreeNames::new(&self.types, env);
        free.block(body, &Env::new());
        if let Some(error) = free.error {
            return Err(error);
        }
        let mut names = free.found;
        names.extend(self.current.required.iter().cloned());
        let mut ordered = self.current.params.clone();
        ordered.retain(|p| names.remove(p));
        ordered.extend(names);

        let mut params = Vec::new();
        let mut arg_codecs = Vec::new();
        for name in &ordered {
            let sent = |e: String| format!("`{name}` has to go to the server, but {e}");
            let ty = env.get(name).cloned().flatten();
            let ty = ty.ok_or_else(|| sent("its type is not known here".into()))?;
            arg_codecs.push(self.codec(&ty).map_err(sent)?);
            params.push(Param {
                mode: ParamMode::Read,
                name: name.clone(),
                ty,
                span,
            });
        }
        let block = Expr::TierRpc {
            tier,
            body: body.clone(),
            span,
        };
        let ret_ty = self.types.expr_ty(&block, &lookup(env));
        let ret_ty = ret_ty.ok_or("the type of this `@server` block is not known here")?;
        self.use_type(&ret_ty, span);
        let result_codec = match self.types.resolve(&ret_ty) {
            TypeExpr::Unit => None,
            _ => Some(self.codec(&ret_ty).map_err(|e| {
                format!("the result of this `@server` block has to go to the client, but {e}")
            })?),
        };

        // The handler of an effect is in the client, around the call of the endpoint.
        let on_server = |name: &&String| match self.others.get(name.as_str()) {
            Some(Item::Table(t)) => t.tier != Tier::Client,
            Some(Item::Effect(_)) => false,
            _ => true,
        };
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let f = &self.current;
        let handler = FnDef {
            tier: Tier::Server,
            reactive: false,
            memo: false,
            fast_math: false,
            is_drop_glue: false,
            is_priv: false,
            origin_module: f.origin_module.clone(),
            name: format!(
                "__rpc_{}_{}",
                f.name.replace(|c| !is_word(c), "_"),
                f.blocks.len()
            ),
            type_params: Vec::new(),
            type_bounds: Vec::new(),
            effect_params: Vec::new(),
            params,
            ret_ty: self.types.without_condition(ret_ty.clone()),
            uses: f.uses.iter().filter(on_server).cloned().collect(),
            fails: f.fails.clone(),
            requires: f.requires.clone(),
            ensures_bind: None,
            ensures: Vec::new(),
            decreases: None,
            body: body.clone(),
            span,
        };
        let is_taken = |name: &str| {
            self.fns.contains_key(name) || self.handlers.iter().any(|other| other.name == name)
        };
        if is_taken(&handler.name) {
            return Err(format!(
                "this `@server` block needs the name `{}`, and another function has it",
                handler.name
            ));
        }
        let args = ordered.iter().map(|name| Expr::Var(name.clone(), span));
        let call = Expr::Call {
            callee: handler.name.clone(),
            args: args.map(CallArg::read).collect(),
            span,
        };
        self.endpoints.push(RpcEndpoint {
            name: handler.name.clone(),
            client_fn: f.name.clone(),
            params: handler.params.clone(),
            arg_codecs,
            ret_ty: handler.ret_ty.clone(),
            result_codec,
            uses: handler.uses.clone(),
            hash: {
                let text = fmt::format_item(&Item::Fn(handler.clone()));
                format!("#{}", sha256_hex(text.as_bytes()))
            },
        });
        // The client knows that the result meets the condition of its type. The server does not have
        // to prove it, because nobody wrote that type.
        self.types.record_fn(&FnDef {
            ret_ty,
            ..handler.clone()
        });
        self.handlers.push(handler);
        self.current.blocks.push(span);
        Ok(call)
    }
}

impl ScopedWalk for PartPass<'_> {
    fn types(&self) -> &DeclaredTypes {
        &self.types
    }

    fn bind(&mut self, env: &mut Env, name: &str, ty: Option<TypeExpr>) {
        if !self.current.bound.insert(name.into()) {
            self.current.changed.insert(name.into());
        }
        if let Some(ty) = &ty {
            self.use_type(ty, self.current.at);
        }
        env.insert(name.into(), ty);
    }

    fn stmt(&mut self, stmt: &mut Stmt, env: &mut Env) {
        if let Stmt::Assign { target, .. } = stmt {
            let (base, span) = lvalue_base(target);
            if env.contains_key(base) {
                self.current.changed.insert(base.into());
            } else {
                self.use_name(base, span);
            }
        }
        self.walk_stmt(stmt, env);
    }

    fn expr(&mut self, e: &mut Expr, env: &Env) {
        let span = e.span();
        self.current.at = span;
        match e {
            Expr::TierRpc { tier, body, .. } if self.tier == Tier::Client => {
                match self.lift(*tier, body, span, env) {
                    Ok(call) => *e = call,
                    Err(reason) => self.refuse(span, reason),
                }
                return;
            }
            Expr::Call { callee, args, .. } => {
                if callee == "secret" && self.tier == Tier::Client {
                    self.refuse(
                        span,
                        "client code cannot make a `Secret`, because everyone can read the client",
                    );
                }
                if !hides_fn(&env.get(callee.as_str()).cloned()) {
                    self.use_name(callee, span);
                }
                self.lend(args);
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                // The type has the method if the variable of the same name does not.
                let of_type = (base_name(receiver), method.as_str());
                if !env.contains_key(receiver) || self.methods.contains(&of_type) {
                    self.use_name(receiver, span);
                }
                self.called_methods.insert(method.clone());
                self.lend(args);
            }
            Expr::MethodCallExpr { method, args, .. } => {
                self.called_methods.insert(method.clone());
                self.lend(args);
            }
            // A variable cannot hide these names.
            Expr::StructLit { name, .. }
            | Expr::VariantLit {
                typestate: name, ..
            }
            | Expr::Handle { effect: name, .. } => self.use_name(name, span),
            Expr::Var(name, _) | Expr::TableIndex { table: name, .. } => {
                if !env.contains_key(name) {
                    self.use_name(name, span);
                }
            }
            Expr::VecLit { ty: Some(ty), .. } => self.use_type(&ty.clone(), span),
            _ => {}
        }
        self.walk_expr(e, env);
    }
}

impl PartPass<'_> {
    /// A callee can change the variables that `args` lends to it.
    fn lend(&mut self, args: &[CallArg]) {
        self.current
            .changed
            .extend(lent(args).map(|(name, _)| name.into()));
    }
}

/// The variables that a call can change.
fn lent(args: &[CallArg]) -> impl Iterator<Item = (&str, Span)> {
    let lent = args.iter().filter(|arg| arg.mode == ParamMode::Mut);
    lent.filter_map(|arg| {
        let mut place = &arg.expr;
        while let Expr::FieldAccess { expr, .. } = place {
            place = expr;
        }
        match place {
            Expr::Var(name, span) => Some((name.as_str(), *span)),
            _ => None,
        }
    })
}

fn lvalue_base(target: &LValue) -> (&str, Span) {
    match target {
        LValue::Var(name, span)
        | LValue::Field {
            base: name, span, ..
        }
        | LValue::TableField {
            table: name, span, ..
        }
        | LValue::Index {
            base: name, span, ..
        } => (name, *span),
    }
}

/// Finds the variables of `outer` in an `@server` block or a condition, and what a block cannot do
/// because it runs on another machine. The walk starts with an empty scope, so a name that is not
/// in scope is not from the block itself.
struct FreeNames<'a> {
    types: &'a DeclaredTypes,
    outer: &'a Env,
    found: BTreeSet<String>,
    /// The loops of the block around the current statement.
    loops: usize,
    error: Option<String>,
}

impl<'a> FreeNames<'a> {
    fn new(types: &'a DeclaredTypes, outer: &'a Env) -> Self {
        FreeNames {
            types,
            outer,
            found: BTreeSet::new(),
            loops: 0,
            error: None,
        }
    }

    /// Notes the use of `name`. Returns whether it is a variable of `outer`.
    fn note(&mut self, name: &str, env: &Env) -> bool {
        let is_outer = !env.contains_key(name) && self.outer.contains_key(name);
        if is_outer {
            self.found.insert(name.into());
        }
        is_outer
    }

    fn note_change(&mut self, name: &str, at: Span, env: &Env) {
        if self.note(name, env) {
            self.refuse(
                at,
                format!("it changes `{name}` of the client. Return the new value"),
            );
        }
    }

    fn refuse(&mut self, at: Span, reason: impl std::fmt::Display) {
        self.error.get_or_insert_with(|| {
            format!(
                "the `@server` block cannot run on another machine: at {}:{} {reason}",
                at.line, at.col
            )
        });
    }
}

impl ScopedWalk for FreeNames<'_> {
    fn types(&self) -> &DeclaredTypes {
        self.types
    }

    fn stmt(&mut self, stmt: &mut Stmt, env: &mut Env) {
        let is_loop = matches!(
            stmt,
            Stmt::While { .. } | Stmt::ForRange { .. } | Stmt::ForIn { .. } | Stmt::ParFor { .. }
        );
        match stmt {
            Stmt::Assign { target, .. } => {
                let (base, span) = lvalue_base(target);
                self.note_change(base, span, env);
            }
            Stmt::Return { span, .. } => self.refuse(
                *span,
                "it returns from the function around it. Make the value the last expression of the block",
            ),
            Stmt::Break(span) | Stmt::Continue(span) if self.loops == 0 => {
                self.refuse(*span, "it leaves a loop around it");
            }
            _ => {}
        }
        self.loops += usize::from(is_loop);
        self.walk_stmt(stmt, env);
        self.loops -= usize::from(is_loop);
    }

    fn expr(&mut self, e: &mut Expr, env: &Env) {
        match e {
            Expr::Var(name, _)
            | Expr::TableIndex { table: name, .. }
            | Expr::MethodCall { receiver: name, .. } => {
                self.note(name, env);
            }
            Expr::Call { callee, .. } => {
                if hides_fn(&self.outer.get(callee.as_str()).cloned()) {
                    self.note(callee, env);
                }
            }
            Expr::Try { span, .. } => {
                self.refuse(*span, "`?` can return from the function around it");
            }
            _ => {}
        }
        if let Expr::Call { args, .. }
        | Expr::MethodCall { args, .. }
        | Expr::MethodCallExpr { args, .. } = e
        {
            for (name, span) in lent(args) {
                self.note_change(name, span, env);
            }
        }
        self.walk_expr(e, env);
    }
}
