//! What a value borrows from a container, and what ends that. A borrow remembers the place that it
//! comes from: a variable, and the way from there through fields and elements. Each change of a
//! container goes through `change_places`, also when a closure or a handler makes it.
use super::*;
use crate::verify::expr_ty::container_elem_ty;
use std::cell::RefCell;

/// How exact a place and what is known about one variable can be. Loops can make both longer in
/// each turn.
const LONGEST_PATH: usize = 6;
const MOST_PLACES: usize = 16;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Field(Rc<str>),
    /// Any element, because an index or a key does not tell which one.
    Element,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Place {
    var: usize,
    path: Vec<Step>,
    /// It can also be any part of what the path names.
    open: bool,
}

type Places = BTreeSet<Place>;

impl Place {
    fn of(var: usize) -> Self {
        Place {
            var,
            path: Vec::new(),
            open: false,
        }
    }

    fn part(mut self, path: &[Step], open: bool) -> Self {
        for step in path {
            self.open |= self.path.len() == LONGEST_PATH;
            if self.open {
                return self;
            }
            self.path.push(step.clone());
        }
        self.open |= open;
        self
    }

    /// The way from here to `other`, if that is this place or a part of it.
    fn way_to<'p>(&self, other: &'p Place) -> Option<&'p [Step]> {
        let way = other.path.strip_prefix(self.path.as_slice());
        way.filter(|_| self.var == other.var)
    }

    /// Whether `part` can be in an element of a container that is at this place.
    fn has_element(&self, part: &Place) -> bool {
        match self.way_to(part) {
            Some([]) | None => part.open && part.way_to(self).is_some(),
            Some([Step::Element, ..]) => true,
            Some(way) => self.open && (part.open || way.contains(&Step::Element)),
        }
    }
}

/// What a change does to a container.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Does {
    /// Its elements stay, but it gets more, or another container takes its place.
    Keeps,
    /// It has as many elements as before, but they can be others.
    Swaps,
    Drops,
    /// It can do anything, also to what is in it.
    All,
}

/// A change of the container at `place`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Change {
    place: Place,
    does: Does,
    /// What the source calls the container.
    name: Rc<str>,
    /// The code that makes the change.
    what: Rc<str>,
    span: Span,
}

/// A container that a `for` goes through.
pub(super) struct Iterated {
    places: Places,
    name: String,
    /// The variables with a smaller binding id are from before the loop.
    first_id: usize,
    /// The code in the loop that changes its length or replaces it.
    changes: BTreeSet<(Span, Rc<str>)>,
}

impl Iterated {
    fn is_changed_by(&self, change: &Change, at: &Place) -> bool {
        let reaches = |place: &Place| {
            at.way_to(place)
                .is_some_and(|way| way.is_empty() || at.open)
        };
        // `g[0]` and `g[1]` are the same place, so only the name tells.
        let is_known = !at.path.contains(&Step::Element) || self.name.starts_with(&*change.name);
        change.does != Does::Swaps && is_known && self.places.iter().any(reaches)
    }
}

/// What an expression gives.
#[derive(Clone, Default)]
pub(super) struct Held {
    /// The places that it is a name for, or that a closure borrows from.
    places: Places,
    /// What a closure changes when it runs.
    changes: BTreeSet<Change>,
}

impl Held {
    fn part(self, way: &[Step], open: bool) -> Self {
        let places = self.places.into_iter();
        Held {
            places: places.map(|place| place.part(way, open)).collect(),
            ..Held::default()
        }
    }

    fn element(self) -> Self {
        self.part(&[Step::Element], false)
    }

    fn join(mut self, other: Held) -> Self {
        self.places.extend(other.places);
        self.changes.extend(other.changes);
        self
    }

    pub(super) fn is_empty(&self) -> bool {
        self.places.is_empty()
    }
}

/// How a variable gets a value.
#[derive(Clone, Copy)]
pub(super) enum Gets {
    /// From `let` or an assignment. A container gets one more owner there.
    Value,
    /// As an element of the value, in a `for`.
    Element,
    /// As something in the value, in a pattern.
    Part,
}

/// Why the element that a variable borrows can be gone.
#[derive(Clone, PartialEq)]
pub(super) struct Expired {
    what: Rc<str>,
    line: usize,
}

/// What a variable is to the places that its value comes from.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tie {
    /// Its value ends with the owner there.
    Borrows,
    /// Another name. The containers in it stay, but not always what they had there.
    Names,
    /// One more owner of a container. Each has a share of its own, so one of them can go, but all
    /// see a change of the container.
    Shares,
}

/// What the variables have from others at one point of a function.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Loans {
    ties: BTreeMap<(usize, Tie), Places>,
    expired: BTreeMap<usize, Expired>,
}

/// Adds `more` to `places`, and keeps them few. A place that is there already changes nothing, so
/// the turns of a loop come to an end.
fn add_places(places: &mut Places, more: impl IntoIterator<Item = Place>) {
    for place in more {
        let covers = |a: &Place, b: &Place| a.open && a.way_to(b).is_some();
        if !places.iter().any(|known| covers(known, &place)) {
            places.retain(|known| !covers(&place, known));
            places.insert(place);
        }
    }
    if places.len() > MOST_PLACES {
        let whole = |place: &Place| Place::of(place.var).part(&[], true);
        *places = places.iter().map(whole).collect();
    }
}

impl Loans {
    fn borrowed(&self, var: usize) -> impl Iterator<Item = &Place> {
        self.ties.get(&(var, Tie::Borrows)).into_iter().flatten()
    }

    /// The places that the variable `var` is a name for.
    fn names(&self, var: usize) -> Places {
        let others = self.ties.get(&(var, Tie::Names)).into_iter().flatten();
        let mut places: Places = self.borrowed(var).chain(others).cloned().collect();
        places.insert(Place::of(var));
        places
    }

    /// All places with the same containers as `places`.
    fn same_containers(&self, places: impl IntoIterator<Item = Place>) -> Places {
        let shares = self.ties.iter().filter(|((_, tie), _)| *tie == Tie::Shares);
        let shares = shares.flat_map(|((var, _), places)| places.iter().map(|place| (*var, place)));
        let shares: Vec<_> = shares.collect();
        let mut found = Places::new();
        let mut left: Vec<_> = places.into_iter().collect();
        while let Some(place) = left.pop() {
            if !found.insert(place.clone()) {
                continue;
            }
            for (var, other) in &shares {
                let whole = Place::of(*var);
                if place.var == *var {
                    left.push((*other).clone().part(&place.path, place.open));
                }
                if let Some(way) = other.way_to(&place) {
                    left.push(whole.part(way, place.open || other.open));
                } else if place.open && place.way_to(other).is_some() {
                    left.push(whole.part(&[], true));
                }
            }
        }
        found
    }

    /// Notes a change of the container at each of the `places`, which can drop its elements.
    fn change(&mut self, places: &Places, why: &Expired) {
        let ends = |borrow: &Place| places.iter().any(|at| at.has_element(borrow));
        for ((var, tie), from) in &self.ties {
            if *tie == Tie::Borrows && from.iter().any(ends) {
                self.expired.entry(*var).or_insert_with(|| why.clone());
            }
        }
    }

    /// The `places` without the variables that `ended`. Another owner can still have what was there.
    fn outlive(&self, places: &Places, ended: &dyn Fn(usize) -> bool) -> Places {
        let (gone, stay): (Vec<_>, Vec<_>) =
            (places.iter().cloned()).partition(|place| ended(place.var));
        let mut left = Places::new();
        add_places(&mut left, stay);
        if !gone.is_empty() {
            let others = self.same_containers(gone).into_iter();
            add_places(&mut left, others.filter(|place| !ended(place.var)));
        }
        left
    }

    /// Forgets the values of the variables that `ended`.
    pub(super) fn end(&mut self, ended: &dyn Fn(usize) -> bool) {
        let mut ties = self.ties.iter();
        if !ties.any(|((var, _), places)| ended(*var) || places.iter().any(|p| ended(p.var))) {
            return;
        }
        let left = self.ties.iter().filter(|((var, _), _)| !ended(*var));
        let left = left.map(|(&(var, tie), places)| {
            let mut places = self.outlive(places, ended);
            places.retain(|place| place.var != var);
            ((var, tie), places)
        });
        self.ties = left.filter(|(_, places)| !places.is_empty()).collect();
    }

    /// Gives `var` a new value from `places`.
    fn set(&mut self, var: usize, places: &Places, tie: Tie) {
        let is_var = |other| other == var;
        let places = self.outlive(places, &is_var);
        self.end(&is_var);
        self.expired.remove(&var);
        if !places.is_empty() {
            self.ties.insert((var, tie), places);
        }
    }

    /// Gives `var` a new value from `places`, when something still uses the old one by this name.
    fn add(&mut self, var: usize, places: &Places, tie: Tie) {
        self.expired.remove(&var);
        let others = places.iter().filter(|place| place.var != var).cloned();
        let others: Vec<_> = others.collect();
        if !others.is_empty() {
            add_places(self.ties.entry((var, tie)).or_default(), others);
        }
    }

    /// Forgets the temporary `var`, from which nothing borrows.
    pub(super) fn remove(&mut self, var: usize) {
        self.ties.remove(&(var, Tie::Borrows));
        self.expired.remove(&var);
    }

    pub(super) fn is_expired(&self, var: usize) -> bool {
        self.expired.contains_key(&var)
    }

    /// Gives what was `expired` before.
    pub(super) fn set_expired(
        &mut self,
        expired: BTreeMap<usize, Expired>,
    ) -> BTreeMap<usize, Expired> {
        std::mem::replace(&mut self.expired, expired)
    }

    pub(super) fn join(&mut self, other: &Loans) {
        for (var, places) in &other.ties {
            add_places(self.ties.entry(*var).or_default(), places.iter().cloned());
        }
        self.join_expired(other, |_| true);
    }

    /// Adds only what is gone of the variables that `is_seen`.
    pub(super) fn join_expired(&mut self, other: &Loans, is_seen: impl Fn(usize) -> bool) {
        for (var, why) in other.expired.iter().filter(|(var, _)| is_seen(**var)) {
            self.expired.entry(*var).or_insert_with(|| why.clone());
        }
    }

    /// What is known about the variables `vars` when the others end.
    pub(super) fn among(&self, vars: &BTreeSet<usize>) -> Loans {
        let mut loans = self.clone();
        loans.end(&|var| !vars.contains(&var));
        loans.expired.retain(|var, _| vars.contains(var));
        loans
    }

    /// Whether nothing borrows anything.
    pub(super) fn is_empty(&self) -> bool {
        self.ties.is_empty() && self.expired.is_empty()
    }
}

impl Checker<'_> {
    /// Whether an element of type `ty` ends with its container, because it has one owner.
    pub(super) fn borrows_resource(&self, ty: &TypeExpr) -> bool {
        self.types.has_custom_drop_outside_containers(ty)
    }

    /// Whether a value of type `ty`, or something in a container in it, has one owner.
    pub(super) fn reaches_resource(&self, ty: &TypeExpr) -> bool {
        self.can_reach_resource(ty, &RefCell::default())
    }

    fn can_reach_resource(&self, ty: &TypeExpr, seen: &RefCell<BTreeSet<String>>) -> bool {
        self.types.has_part(ty, &|part| {
            let in_container = container_elem_ty(part).is_some_and(|elem| {
                let is_new = seen.borrow_mut().insert(elem.display());
                is_new && self.can_reach_resource(&elem, seen)
            });
            in_container || self.custom_drop(part).is_some()
        })
    }

    fn held_by(&self, name: &str, env: &BTreeMap<String, VarInfo>) -> Held {
        let Some(info) = env.get(name) else {
            return Held::default();
        };
        let changes = self.closure_changes.get(&info.binding_id);
        Held {
            places: self.moves.loans.names(info.binding_id),
            changes: changes.cloned().unwrap_or_default(),
        }
    }

    /// What the checked expression `value` gives.
    pub(super) fn held(&self, value: &Expr, env: &BTreeMap<String, VarInfo>) -> Held {
        let block = |block: &Block| match &block.tail {
            Some(tail) if !block_always_terminates(block) => self.held_tail(tail),
            _ => Held::default(),
        };
        match Self::peel_transparent_expr(value) {
            Expr::Var(name, _) => self.held_by(name, env),
            Expr::FieldAccess { expr, field, .. } => {
                let step = Step::Field(field.as_str().into());
                self.held(expr, env).part(&[step], false)
            }
            Expr::TableIndex { table, .. } => self.held_by(table, env).element(),
            Expr::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let ty = env.get(receiver).map(|info| info.ty.clone());
                let of = || self.held_by(receiver, env);
                self.held_result(of, ty.as_ref(), method, args, env)
            }
            Expr::MethodCallExpr {
                receiver,
                method,
                args,
                ..
            } => {
                let ty = self.place_ty(receiver, env);
                let of = || self.held(receiver, env);
                self.held_result(of, ty.as_ref(), method, args, env)
            }
            Expr::IfExpr {
                then_blk, else_blk, ..
            } => block(then_blk).join(block(else_blk)),
            Expr::Match { arms, .. } => {
                let ends = |arm: &&MatchArm| !Self::expr_always_terminates(&arm.body);
                let arms = arms.iter().filter(ends);
                arms.fold(Held::default(), |held, arm| {
                    held.join(self.held_tail(&arm.body))
                })
            }
            Expr::Handle { body, .. } | Expr::Old(body, _) => self.held(body, env),
            Expr::TierRpc { body, .. } => block(body),
            Expr::Closure { body, .. } => {
                let made = self.closures_made.get(&body.span().place());
                made.cloned().unwrap_or_default()
            }
            _ => Held::default(),
        }
    }

    /// What `method` gives of the receiver `of`, which has the type `ty`.
    fn held_result(
        &self,
        of: impl Fn() -> Held,
        ty: Option<&TypeExpr>,
        method: &str,
        args: &[CallArg],
        env: &BTreeMap<String, VarInfo>,
    ) -> Held {
        if !self.gives_element(ty, method) {
            return Held::default();
        }
        if method == "values" {
            // A new vector, but its elements are those of the map.
            return of().part(&[], true);
        }
        // `get_or` can also give its default.
        let defaults = args.iter().skip(1).map(|arg| self.held(&arg.expr, env));
        defaults.fold(of().element(), Held::join)
    }

    fn held_tail(&self, tail: &Expr) -> Held {
        let noted = self.tails.get(&tail.span().place());
        noted.map(|tail| tail.held.clone()).unwrap_or_default()
    }

    /// What the value of a block or an arm gives to the code around it, when the variables from
    /// `first` on end.
    pub(super) fn held_after(
        &self,
        tail: &Expr,
        first: usize,
        env: &BTreeMap<String, VarInfo>,
    ) -> Held {
        let held = self.held(tail, env);
        let outlive = |places: &Places| self.moves.loans.outlive(places, &|var| var >= first);
        let changes = held.changes.iter().flat_map(|change| {
            let places = outlive(&BTreeSet::from([change.place.clone()]));
            places.into_iter().map(|place| Change {
                place,
                ..change.clone()
            })
        });
        Held {
            places: outlive(&held.places),
            changes: changes.collect(),
        }
    }

    /// Notes what the variable `var` holds after it gets `value`.
    pub(super) fn note_loans(
        &mut self,
        var: &VarInfo,
        value: &Expr,
        gets: Gets,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let is_closure = closure_sig(&var.ty).is_some();
        if !is_closure && !self.shares_storage(&var.ty) && !self.reaches_resource(&var.ty) {
            return;
        }
        let held = self.held(value, env);
        let held = match gets {
            Gets::Value => held,
            Gets::Element => held.element(),
            Gets::Part => held.part(&[], true),
        };
        let tie = match gets {
            Gets::Value if self.is_container_ty(&var.ty) => Tie::Shares,
            _ if is_closure || self.borrows_resource(&var.ty) => Tie::Borrows,
            _ => Tie::Names,
        };
        let id = var.binding_id;
        let changes_it = |held: &Held| held.changes.iter().any(|change| change.place.var == id);
        if self.closures_made.values().any(changes_it) {
            // The closure has its own share of the old container and still changes that one.
            self.moves.loans.add(id, &held.places, tie);
        } else {
            self.moves.loans.set(id, &held.places, tie);
        }
        if is_closure {
            self.closure_changes.insert(id, held.changes);
        }
    }

    /// What a closure with this `body` borrows from the variables of `env`. A container that it
    /// captures gives it a fresh element in each run.
    pub(super) fn captured_loans(&self, body: &Expr, env: &BTreeMap<String, VarInfo>) -> Places {
        let mut names = BTreeSet::new();
        collect_free_vars_expr(body, &BTreeSet::new(), &mut names);
        let names = names.iter().map(|n| n.strip_prefix("fn:").unwrap_or(n));
        let vars = names.filter_map(|name| Some(env.get(name)?.binding_id));
        let loans = vars.flat_map(|var| self.moves.loans.borrowed(var));
        loans.cloned().collect()
    }

    /// Keeps what the closure with this `body` holds for the variable that gets it.
    pub(super) fn note_closure(&mut self, body: &Expr, places: Places, facts: &ClosureFacts) {
        let held = Held {
            places,
            changes: facts.drops.clone(),
        };
        self.closures_made.insert(body.span().place(), held);
    }

    /// Lends `held` to the new variable `id`, for the time of a call.
    pub(super) fn lend_temporary(&mut self, id: usize, held: Held) {
        self.moves.loans.set(id, &held.places, Tie::Borrows);
    }

    /// Notes what `what` does to the container `value`.
    pub(super) fn change_container(
        &mut self,
        value: &Expr,
        does: Does,
        what: &str,
        span: Span,
        env: &BTreeMap<String, VarInfo>,
    ) {
        if self.closure.is_none() && self.iterated.is_empty() && self.moves.loans.is_empty() {
            return;
        }
        let name: Rc<str> = fmt::format_expr(value).into();
        let changed = self.held(value, env).places.into_iter();
        let changes = changed.map(|place| Change {
            place: place.part(&[], does == Does::All),
            does,
            name: name.clone(),
            what: what.into(),
            span,
        });
        self.change_places(changes.collect());
    }

    /// Makes the `changes`: those of code here, or what a closure does that runs here.
    pub(super) fn change_places(&mut self, changes: BTreeSet<Change>) {
        for change in changes {
            let reached = self.moves.loans.same_containers([change.place.clone()]);
            self.change_iterated(&change, &reached);
            if change.does != Does::Keeps {
                let why = Expired {
                    what: change.what.clone(),
                    line: change.span.line,
                };
                self.moves.loans.change(&reached, &why);
            }
            if let Some(closure) = &mut self.closure {
                // Each run of the closure does this again, whoever has the container then.
                for place in reached {
                    if closure.is_outside(place.var) {
                        let change = Change {
                            place,
                            ..change.clone()
                        };
                        closure.facts.drops.insert(change);
                    }
                }
            }
        }
    }

    /// Notes the `change` of the containers at `places` for the loops that go through one of them.
    fn change_iterated(&mut self, change: &Change, places: &Places) {
        let closure = self.closure.as_ref();
        let found = self.iterated.iter_mut().rev().find(|iterated| {
            // A closure that the loop makes changes something only when it runs.
            let runs = closure.is_none_or(|closure| !closure.is_outside(iterated.first_id));
            runs && places.iter().any(|at| iterated.is_changed_by(change, at))
        });
        if let Some(iterated) = found {
            iterated.changes.insert((change.span, change.what.clone()));
        }
    }

    /// Starts the body of a `for` through `value`.
    pub(super) fn start_iteration(&mut self, value: &Expr, env: &BTreeMap<String, VarInfo>) {
        let value = Self::peel_transparent_expr(value);
        let is_place = matches!(
            value,
            Expr::Var(..) | Expr::FieldAccess { .. } | Expr::TableIndex { .. }
        );
        // Every other value is a new one.
        let places = match is_place {
            true => self.held(value, env).places,
            false => Places::new(),
        };
        self.iterated.push(Iterated {
            places,
            name: fmt::format_expr(value),
            first_id: self.next_binding_id,
            changes: BTreeSet::new(),
        });
    }

    /// Refuses what the body of the `for` changed in the container that it goes through.
    pub(super) fn end_iteration(&mut self, f: &FnDef) {
        let Some(Iterated { name, changes, .. }) = self.iterated.pop() else {
            return;
        };
        for (span, what) in changes {
            self.error(
                "CHANGED_IN_FOR",
                &f.name,
                span,
                format!("`{what}` changes '{name}' while a `for` goes through its elements"),
                vec![format!(
                    "change '{name}' after the loop, go through `{name}.clone()`, or loop over the indices with `for i in 0..{name}.len()`"
                )],
            );
        }
    }

    /// Notes that the variable `name` gets another value, so this owner of the old one goes.
    pub(super) fn replace_value(
        &mut self,
        name: &str,
        span: Span,
        env: &BTreeMap<String, VarInfo>,
    ) {
        if let Some(info) = env.get(name) {
            let change = Change {
                place: Place::of(info.binding_id).part(&[], true),
                does: Does::All,
                name: name.into(),
                what: format!("{name} = ...").into(),
                span,
            };
            let places = BTreeSet::from([change.place.clone()]);
            self.change_iterated(&change, &places);
            let why = Expired {
                what: change.what,
                line: span.line,
            };
            self.moves.loans.change(&places, &why);
        }
    }

    /// Refuses to use the variable `id` when a change can have dropped what it borrows.
    pub(super) fn refuse_expired_element(
        &mut self,
        name: &str,
        id: usize,
        f: &FnDef,
        span: Span,
    ) -> bool {
        let advice = format!(
            "read the data you need from '{name}' before the change, or borrow the element again in a variable with a new name afterward"
        );
        self.refuse_expired(name, id, advice, f, span)
    }

    /// Refuses the next turn of a `for`, which gets its elements from the start of the loop, when a
    /// change can have dropped one. The variable `id` has the current one.
    pub(super) fn refuse_next_element(&mut self, name: &str, id: usize, f: &FnDef, span: Span) {
        let advice =
            "leave the loop with `break` after the change, or loop over the indices and get \
             the element in each turn"
                .into();
        self.refuse_expired(name, id, advice, f, span);
    }

    fn refuse_expired(
        &mut self,
        name: &str,
        id: usize,
        advice: String,
        f: &FnDef,
        span: Span,
    ) -> bool {
        let Some(Expired { what, line }) = self.moves.loans.expired.get(&id) else {
            return false;
        };
        let message = format!(
            "cannot use '{name}' because `{what}` on line {line} may have dropped its borrowed element"
        );
        self.error("DROP_EXPIRED_BORROW", &f.name, span, message, vec![advice]);
        true
    }

    /// Notes what the built-in `method` does to `receiver`, which has the type `ty`.
    pub(super) fn change_by_method(
        &mut self,
        receiver: &Expr,
        ty: &TypeExpr,
        method: &str,
        span: Span,
        env: &BTreeMap<String, VarInfo>,
    ) {
        let TypeExpr::Named(owner) = self.resolve_alias(ty) else {
            return;
        };
        let does = match method {
            "reserve" => return,
            "push" => Does::Keeps,
            "set" | "sort" | "reverse" => Does::Swaps,
            _ => Does::Drops,
        };
        let mutates = builtins::lookup(owner, method, false).is_some_and(|op| op.mutates);
        if mutates && self.is_container_ty(ty) {
            let what = format!("{}.{method}", fmt::format_expr(receiver));
            self.change_container(receiver, does, &what, span, env);
        }
    }
}
