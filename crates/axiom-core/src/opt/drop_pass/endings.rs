//! Which containers can end while some code runs. Whoever reads one across that code needs a share.
//!
//! An element has many names, so for elements there is one answer for all containers. It is yes,
//! unless everything that the code does is known to keep them. A variable has its own share of its
//! container, so that one ends early only if the variable itself gets another value.

use super::*;
use crate::opt::walk::{Part, expr_parts, stmt_parts};
use crate::verify::builtins;
use crate::verify::check::BUILT_IN;

/// What code that runs can end.
#[derive(Default)]
pub(super) struct Endings {
    /// Whether some container can lose an element.
    pub(super) elements: bool,
    /// The variables that can get another value, as a whole or in a field.
    pub(super) variables: BTreeSet<String>,
}

impl Endings {
    pub(super) fn is_empty(&self) -> bool {
        !self.elements && self.variables.is_empty()
    }

    /// Whether the container that `e` reads can be one that ends.
    pub(super) fn can_end(&self, e: &Expr) -> bool {
        projection_root(e).map_or(self.elements, |name| self.variables.contains(name))
    }
}

/// What a call can do, by the signature of the function. A function cannot change what it only
/// reads: Tier 0 refuses that.
pub(super) struct Callee {
    params: Vec<ParamMode>,
    /// Whether it changes only what it gets as `mut` or `take`. A callback, a handler or a table can
    /// lead to other containers.
    only_args: bool,
}

/// The functions and the methods of a module.
#[derive(Default)]
pub(super) struct Callees {
    fns: BTreeMap<String, Callee>,
    methods: BTreeMap<(String, String), Callee>,
}

impl Callees {
    pub(super) fn of(m: &Module, types: &DeclaredTypes) -> Self {
        let has_container = |ty: &TypeExpr| types.has_part(ty, &|part| types.is_container(part));
        let mut known = builtins::builtin_effects();
        known.extend(m.items.iter().filter_map(|item| match item {
            Item::Table(t) if !t.fields.iter().any(|c| has_container(&c.ty)) => {
                Some(t.name.as_str())
            }
            _ => None,
        }));
        let callee = |params: &[Param], uses: &[String], is_generic: bool| {
            let is_callback = |part: &TypeExpr| matches!(part, TypeExpr::Fn { .. });
            Callee {
                params: params.iter().map(|p| p.mode).collect(),
                only_args: !is_generic
                    && uses.iter().all(|effect| known.contains(effect.as_str()))
                    && !params.iter().any(|p| types.has_part(&p.ty, &is_callback)),
            }
        };
        let mut callees = Self::default();
        for item in &m.items {
            match item {
                Item::Fn(f) => {
                    let of = callee(&f.params, &f.uses, !f.type_params.is_empty());
                    callees.fns.insert(f.name.clone(), of);
                }
                Item::ExternFn(f) => {
                    let uses = f.uses.as_deref().unwrap_or_default();
                    let of = callee(&f.params, uses, false);
                    callees.fns.entry(f.name.clone()).or_insert(of);
                }
                Item::Impl(im) => {
                    for f in &im.methods {
                        let is_generic = !im.type_params.is_empty() || !f.type_params.is_empty();
                        let of = callee(&f.params, &f.uses, is_generic);
                        let at = (im.target_ty.clone(), f.name.clone());
                        callees.methods.insert(at, of);
                    }
                }
                _ => {}
            }
        }
        callees
    }
}

/// The walk over the code. `types` has the variables that the pass made, too.
pub(super) struct Finder<'a> {
    pub(super) ip: &'a InterprocInfo,
    pub(super) types: &'a BTreeMap<String, TypeExpr>,
    pub(super) found: Endings,
}

impl Finder<'_> {
    pub(super) fn part(&mut self, part: Part) {
        match part {
            Part::Expr(e) => {
                self.expr(e);
                expr_parts(e, &mut |part| self.part(part));
            }
            Part::Block(blk) => {
                for stmt in &mut blk.stmts {
                    self.stmt(stmt);
                    stmt_parts(stmt, &mut |part| self.part(part));
                }
                if let Some(tail) = &mut blk.tail {
                    self.part(Part::Expr(tail));
                }
            }
        }
    }

    /// Adds what `stmt` does without its parts.
    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Assign { target, .. } => self.assign(target),
            // A variable that ends has its own share only.
            Stmt::Let { .. }
            | Stmt::Return { .. }
            | Stmt::Fail { .. }
            | Stmt::If { .. }
            | Stmt::While { .. }
            | Stmt::ForRange { .. }
            | Stmt::ForIn { .. }
            | Stmt::ParFor { .. }
            | Stmt::Parallel { .. }
            | Stmt::Spawn { .. }
            | Stmt::Arena { .. }
            | Stmt::ExprStmt { .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => {}
        }
    }

    /// Adds what `e` does without its parts.
    pub(super) fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Call { callee, args, .. } => {
                if self.var(callee).is_some() {
                    self.found.elements = true;
                    return self.call(None, args);
                }
                let of = self.ip.callees.fns.get(callee);
                self.found.elements |= of.is_none() && !BUILT_IN.contains(&callee.as_str());
                self.call(of, args);
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
            } => match self.var(receiver) {
                Some(ty) => {
                    let of = Expr::Var(receiver.clone(), *span);
                    self.method(&of, ty.as_ref(), method, args);
                }
                None => self.named_method(receiver, method, args),
            },
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                let ty = self.ty(receiver);
                self.method(receiver, ty.as_ref(), method, args);
            }
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::BoolLit(..)
            | Expr::StrLit(..)
            | Expr::UnitLit(_)
            | Expr::Var(..)
            | Expr::Old(..)
            | Expr::Hole { .. }
            | Expr::Unary { .. }
            | Expr::Binary { .. }
            | Expr::FieldAccess { .. }
            | Expr::TableIndex { .. }
            | Expr::StructLit { .. }
            | Expr::VariantLit { .. }
            | Expr::Declassify { .. }
            | Expr::Sanitize { .. }
            | Expr::TierRpc { .. }
            | Expr::Match { .. }
            | Expr::IfExpr { .. }
            | Expr::Handle { .. }
            // Its body counts as if it ran here.
            | Expr::Closure { .. }
            | Expr::Comptime { .. }
            | Expr::Try { .. }
            | Expr::FormatStr { .. }
            | Expr::VecLit { .. } => {}
        }
    }

    fn assign(&mut self, target: &LValue) {
        let ty = (self.ip.declared_types).target_ty(target, &|name| self.var(name));
        match target {
            LValue::Var(name, _) | LValue::Field { base: name, .. } => {
                self.found.elements |= self.owns_elements(ty.as_ref());
                self.found.variables.insert(name.clone());
            }
            LValue::TableField { .. } | LValue::Index { .. } => {
                self.found.elements |= self.has_container(ty.as_ref());
            }
        }
    }

    fn call(&mut self, callee: Option<&Callee>, args: &[CallArg]) {
        self.found.elements |= callee.is_some_and(|of| !of.only_args);
        for (nth, arg) in args.iter().enumerate() {
            let declared = callee.and_then(|of| of.params.get(nth));
            let mode = declared.copied().filter(|_| arg.mode == ParamMode::Read);
            self.lend(&arg.expr, mode.unwrap_or(arg.mode));
        }
    }

    /// `place` goes to a function that has it as `mode`.
    fn lend(&mut self, place: &Expr, mode: ParamMode) {
        if mode == ParamMode::Read {
            return;
        }
        let ty = self.ty(place);
        self.found.elements |= match projection_root(place) {
            Some(name) => {
                // Tier 0 refuses to read a variable that the same statement takes.
                if mode == ParamMode::Mut {
                    self.found.variables.insert(name.clone());
                }
                self.owns_elements(ty.as_ref())
            }
            // It can be an element, which the caller then replaces.
            None => self.has_container(ty.as_ref()),
        };
    }

    fn method(&mut self, of: &Expr, ty: Option<&TypeExpr>, method: &str, args: &[CallArg]) {
        let ip = self.ip;
        if let Some(TypeExpr::Named(name) | TypeExpr::Typestate(name, _)) =
            ty.map(|ty| ip.resolve_ty(ty))
        {
            if let Some(callee) = ip.callees.methods.get(&(name.clone(), method.into())) {
                let receiver = CallArg::read(of.clone());
                let args: Vec<_> = [receiver].into_iter().chain(args.iter().cloned()).collect();
                return self.call(Some(callee), &args);
            }
            if ip
                .declared_types
                .is_container(&TypeExpr::Named(name.clone()))
            {
                self.call(None, args);
                self.found.elements |=
                    !builtins::keeps_elements(name, method) && self.owns_elements(ty);
                return;
            }
        }
        self.call(None, args);
        self.lend(of, ParamMode::Mut);
        self.found.elements = true;
    }

    /// A method of a name that is not a variable: a table, a module, an effect or a type.
    fn named_method(&mut self, name: &str, method: &str, args: &[CallArg]) {
        let ip = self.ip;
        if let Some(callee) = ip.callees.methods.get(&(name.into(), method.into())) {
            return self.call(Some(callee), args);
        }
        self.call(None, args);
        self.found.elements |= if ip.table_names.contains(name) {
            !builtins::keeps_elements(builtins::TABLE, method)
                && self.has_container(Some(&TypeExpr::Named(name.into())))
        } else {
            builtins::lookup(name, method, true).is_none_or(|op| op.mutates)
        };
    }

    /// Whether a container in a value of this type has elements that own something.
    fn owns_elements(&self, ty: Option<&TypeExpr>) -> bool {
        let owns = |part: &TypeExpr| self.ip.owned_element(part).is_some();
        ty.is_none_or(|ty| self.ip.declared_types.has_part(ty, &owns))
    }

    fn has_container(&self, ty: Option<&TypeExpr>) -> bool {
        let counts = |part: &TypeExpr| self.ip.counts_owners(part);
        ty.is_none_or(|ty| self.ip.declared_types.has_part(ty, &counts))
    }

    /// The type of a variable, or `None` if there is no such variable.
    fn var(&self, name: &str) -> Option<Option<TypeExpr>> {
        let made = self.types.get(name).map(|ty| Some(ty.clone()));
        made.or_else(|| self.ip.handles.variables.get(name).cloned())
    }

    fn ty(&self, e: &Expr) -> Option<TypeExpr> {
        self.ip.declared_types.expr_ty(e, &|name| self.var(name))
    }
}

/// A reader can borrow only from a named owner that lives through its block.
/// From the definition through the last use, no statement may end an element or replace that owner.
/// A nested loop counts as one statement, and a value that may leave the interval keeps its share.
pub(super) fn borrowing_readers(
    blk: &mut Block,
    ip: &InterprocInfo,
    types: &BTreeMap<String, TypeExpr>,
    moved: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    let mut readers = BTreeMap::new();
    for stmt in &blk.stmts {
        let Stmt::Let { name, value, .. } = stmt else {
            continue;
        };
        if !types.contains_key(name)
            || ip.handles.passed.contains(name)
            || ip.handles.replaced.contains(name)
            || moved.contains(name)
        {
            continue;
        }
        let Some(owner) = ip.element_read(value, types).and_then(|read| read.owner) else {
            continue;
        };
        if !moved.contains(owner) {
            readers.insert(name.clone(), owner.clone());
        }
    }
    if readers.is_empty() {
        return readers;
    }

    // A use of a borrowed payload is a use of its reader, transitively.
    // Record whole statements: a match or a loop can assign a payload to an
    // outer name, even though the binding itself only lives inside that statement.
    let mut sources = BTreeMap::<String, BTreeSet<String>>::new();
    let mut steps = Vec::new();
    let mut finder = Finder {
        ip,
        types,
        found: Endings::default(),
    };
    for stmt in &mut blk.stmts {
        let mut used = BTreeSet::new();
        collect_all_vars_in_stmts(std::slice::from_ref(stmt), &mut used);
        finder.stmt(stmt);
        stmt_parts(stmt, &mut |part| finder.part(part));
        let ends = std::mem::take(&mut finder.found);
        let defined = match stmt {
            Stmt::Let { name, .. } => Some(name.clone()),
            _ => None,
        };
        for name in defined.iter().chain(&ends.variables) {
            // A counted handle either gets its own share, or is itself a
            // candidate below and will get a share if its lifetime needs one.
            if let Some(Some(ty)) = finder.var(name) {
                let ty = ip.resolve_ty(&ty);
                if ip.counts_owners(ty)
                    || ty.is_numeric()
                    || matches!(ty, TypeExpr::Bool | TypeExpr::Unit | TypeExpr::Key(_))
                {
                    continue;
                }
            }
            sources
                .entry(name.clone())
                .or_default()
                .extend(used.iter().cloned());
        }
        steps.push((used, ends, defined));
    }
    if let Some(tail) = &mut blk.tail {
        let mut used = BTreeSet::new();
        collect_all_vars_in_expr(tail, &mut used);
        finder.part(Part::Expr(tail));
        steps.push((used, finder.found, None));
    }

    // A use starts a live interval in this backward walk. The binding ends it.
    let mut live = BTreeSet::new();
    for (mut used, ends, defined) in steps.into_iter().rev() {
        // Removing visited edges also handles cycles through assignments. The
        // first use reached here is already the last one in execution order.
        while let Some(name) = used.pop_first() {
            if let Some(from) = sources.remove(&name) {
                used.extend(from);
            }
            if readers.contains_key(&name) {
                live.insert(name);
            }
        }
        if !ends.is_empty() {
            live.retain(|name| {
                if ends.elements
                    || ends.variables.contains(name)
                    || ends.variables.contains(&readers[name])
                {
                    readers.remove(name);
                    return false;
                }
                true
            });
        }
        if let Some(name) = defined {
            live.remove(&name);
        }
    }
    readers
}
