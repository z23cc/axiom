//! Where `return`, `break`, `continue` and `?` go. Some code runs apart from the function around it,
//! such as a closure or a task. A jump can end that code, but not the function.
use super::*;

/// The code that a `return` ends.
pub(super) enum Body {
    /// The body of the function.
    Function,
    /// Code of its own that gives a value, with its name, such as `a closure`, and the type that
    /// the code around it expects.
    Value(&'static str, Option<TypeExpr>, Returned),
    /// Code of its own whose value nothing takes, such as `a task`.
    Unit(&'static str),
    /// A turn of `par_for`, which only a bare `return;` can end early.
    Turn,
    /// Code whose value is its last expression, such as `a contract`. No jump ends it.
    Expression(&'static str),
}

/// The type of a value, and before it whether the type is only a guess.
type Given = (bool, TypeExpr);

/// What each `return` gives, by its place. The body of a loop is checked more than once.
type Returned = BTreeMap<usize, (Given, Span)>;

impl Body {
    /// What the code is, if it is not the function itself.
    pub(super) fn name(&self) -> Option<&'static str> {
        match self {
            Self::Function => None,
            Self::Value(name, ..) | Self::Unit(name) | Self::Expression(name) => Some(name),
            Self::Turn => Some("a turn of `par_for`"),
        }
    }

    /// The type that a `return` in the code of `f` has to give, if it is known.
    pub(super) fn expected(&self, f: &FnDef) -> Option<TypeExpr> {
        match self {
            Self::Function => Some(f.ret_ty.clone()),
            Self::Value(_, expected, _) => expected.clone(),
            Self::Unit(_) | Self::Turn | Self::Expression(_) => None,
        }
    }
}

impl Checker<'_> {
    /// Checks code that runs as a `body` of its own.
    pub(super) fn in_body<T>(&mut self, body: Body, check: impl FnOnce(&mut Self) -> T) -> T {
        self.run_body(body, check).0
    }

    /// Checks the `code` of a body called `name`, and tells the type of its value, which can be the
    /// `expected` one. `check` gives the type at the end of the code, which it reaches or not.
    pub(super) fn in_value_body(
        &mut self,
        (name, expected): (&'static str, Option<&TypeExpr>),
        code: &Expr,
        f: &FnDef,
        check: impl FnOnce(&mut Self) -> Given,
    ) -> TypeExpr {
        let body = Body::Value(name, expected.cloned(), Returned::new());
        let (end, body) = self.run_body(body, check);
        let Body::Value(_, _, returned) = body else {
            return end.1;
        };
        let known = |(is_guess, _): &&Given| !is_guess;
        let mut given = returned.values().map(|(given, _)| given);
        let (is_guess, ty) = match Self::expr_always_terminates(code) {
            true => (given.clone().find(known).or_else(|| given.next())).unwrap_or(&end),
            false => &end,
        };
        for ((guessed, other), span) in returned.values() {
            if !is_guess && !guessed && !self.types_branch_compatible(other, ty) {
                let (other, ty) = (other.display(), ty.display());
                self.error(
                    "RETURN_TYPE_MISMATCH",
                    &f.name,
                    *span,
                    format!("this `return` gives {name} the value type {other}, but it has {ty}"),
                    vec!["give a value of the same type on each path".into()],
                );
            }
        }
        returned
            .values()
            .filter(|((guess, _), _)| !guess)
            .fold(ty.clone(), |joined, ((_, other), _)| {
                self.join_branch_types(joined, other.clone())
            })
    }

    fn run_body<T>(&mut self, body: Body, check: impl FnOnce(&mut Self) -> T) -> (T, Body) {
        let outer = std::mem::replace(&mut self.body, body);
        let loop_depth = std::mem::take(&mut self.loop_depth);
        let loop_exits = std::mem::take(&mut self.loop_exits);
        let checked = check(self);
        self.loop_exits = loop_exits;
        self.loop_depth = loop_depth;
        (checked, std::mem::replace(&mut self.body, outer))
    }

    /// Checks a `return` with the type of what it gives, if it gives a value.
    pub(super) fn check_return(&mut self, given: Option<Given>, f: &FnDef, span: Span) {
        if matches!(self.body, Body::Turn) && given.is_some() {
            self.error(
                "RETURN_TYPE_MISMATCH",
                &f.name,
                span,
                "a turn of `par_for` cannot return a value".into(),
                vec!["use `return;` to end this turn".into()],
            );
            return;
        }
        let given = given.unwrap_or((false, TypeExpr::Unit));
        if let Body::Value(_, _, returned) = &mut self.body {
            returned.insert(span.start, (given, span));
            return;
        }
        match &self.body {
            Body::Function if !self.type_assignable(&given.1, &f.ret_ty) => {
                let advice = self.take_out_advice(&given.1, Some(&f.ret_ty));
                let (given, ret) = (given.1.display(), f.ret_ty.display());
                let message = format!(
                    "return value type {given} is incompatible with function return type {ret}"
                );
                let advice = advice.into_iter().collect();
                self.error("RETURN_TYPE_MISMATCH", &f.name, span, message, advice);
            }
            Body::Expression(_) => self.refuse_jump("RETURN_OUT_OF_BLOCK", "return", f, span),
            _ => {}
        }
    }

    /// Checks that a `break` or a `continue`, which is the `keyword`, is in a loop.
    pub(super) fn check_loop_jump(&mut self, code: &str, keyword: &str, f: &FnDef, span: Span) {
        if self.loop_depth > 0 {
            return;
        }
        if matches!(self.body, Body::Function) {
            let message = format!("`{keyword}` can only be used inside a `while` or `for` loop");
            self.error(code, &f.name, span, message, vec![]);
        } else {
            self.refuse_jump(code, keyword, f, span);
        }
    }

    /// Whether a `?` can end the code here. If not, it is refused.
    pub(super) fn check_try_target(&mut self, f: &FnDef, span: Span) -> bool {
        let Some(name) = self.body.name() else {
            return true;
        };
        let message = format!("`?` cannot leave {name}");
        let advice = vec!["use `match` there, or `unwrap_or`".into()];
        self.error("TRY_RETURN_MISMATCH", &f.name, span, message, advice);
        false
    }

    fn refuse_jump(&mut self, code: &str, keyword: &str, f: &FnDef, span: Span) {
        let name = self.body.name().unwrap_or("this code");
        let advice = match (&self.body, keyword) {
            (Body::Expression(_), _) => vec!["give the value as the last expression of it".into()],
            (Body::Unit(_) | Body::Turn, "continue") => vec![format!("`return;` ends {name}")],
            _ => vec![],
        };
        let message = format!("`{keyword}` cannot leave {name}");
        self.error(code, &f.name, span, message, advice);
    }
}
