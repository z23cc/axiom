//! Which operations of effects code calls at the same time as other code, or in a task. The arm of a
//! handler runs where the handled code calls the operation. So it can race with that code, and with
//! itself.
use super::races::{Use, Uses};
use super::*;

/// A function, by its name and its place in the source.
pub(super) type FnPlace = (String, (usize, usize, usize, usize));

fn place_of(f: &FnDef) -> FnPlace {
    (f.name.clone(), f.span.place())
}

/// What performs an effect in some code.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum By {
    /// The code itself, in a `par_for`, a `parallel` or a `spawn`.
    Turn,
    /// The code itself, in a `spawn`.
    Task,
    /// This function, which the code calls or passes on.
    Function(FnPlace),
    /// The arms of a handler in the code, by its place in `Checker::handlers`.
    Arms(usize),
}

/// The effects that some code can perform at the same time as other code, and by what.
pub(super) type Performs = BTreeSet<(String, By)>;

/// The code whose effects are collected now.
pub(super) struct Performer {
    performs: Performs,
    /// The effect of the handler around the code. What the body of a function or a closure performs
    /// counts where that runs.
    handled: Option<String>,
    /// How many blocks around the code run at the same time as others, and how many of these are
    /// tasks.
    parallel: usize,
    tasks: usize,
}

/// A handler, and what the code in it and under it does.
pub(super) struct Handler {
    effect: String,
    /// The function that has it.
    function: String,
    arms: Vec<Arm>,
    /// What the handled code uses.
    used: Uses,
    performs: Performs,
}

struct Arm {
    name: String,
    span: Span,
    used: BTreeSet<Use>,
}

impl Checker<'_> {
    /// Runs `check` on some code, and tells what that performs. The effect `handled` is the one of
    /// the handler around it.
    pub(super) fn performed_by<T>(
        &mut self,
        handled: Option<&str>,
        check: impl FnOnce(&mut Self) -> T,
    ) -> (T, Performs) {
        self.performers.push(Performer {
            performs: Performs::new(),
            handled: handled.map(String::from),
            parallel: self.parallel,
            tasks: self.tasks,
        });
        let checked = check(self);
        let performer = self.performers.pop();
        (checked, performer.map(|p| p.performs).unwrap_or_default())
    }

    /// Notes that the code performs `effect`, and what does that if it is not the code itself.
    pub(super) fn note_performed(&mut self, effect: &str, by: Option<&By>) {
        if !self.effects.contains_key(effect) {
            return;
        }
        for performer in self.performers.iter_mut().rev() {
            let turn = (self.parallel > performer.parallel).then_some(By::Turn);
            let task = (self.tasks > performer.tasks).then_some(By::Task);
            for by in turn.into_iter().chain(task).chain(by.cloned()) {
                performer.performs.insert((effect.to_string(), by));
            }
            if performer.handled.as_deref().is_none_or(|e| e == effect) {
                return;
            }
        }
    }

    /// Notes what a closure or a function does that runs here.
    pub(super) fn note_facts(&mut self, facts: &ClosureFacts, span: Span) {
        self.note_uses(&facts.used, span);
        for effect in &facts.uses {
            self.note_performed(effect, None);
        }
        for (effect, by) in &facts.performs {
            self.note_performed(effect, Some(by));
        }
    }

    /// What a call of `f` can perform.
    pub(super) fn performs_of_fn(f: &FnDef) -> Performs {
        let by = |effect: &String| (effect.clone(), By::Function(place_of(f)));
        f.uses.iter().map(by).collect()
    }

    pub(super) fn record_pure_scalar(&mut self, f: &FnDef) {
        self.performed.insert(place_of(f), Performs::new());
    }

    pub(super) fn check_fn(&mut self, f: &FnDef, prefix: usize) {
        let ((), performs) = self.performed_by(None, |checker| checker.check_fn_code(f, prefix));
        self.performed.insert(place_of(f), performs);
    }

    /// Notes a handler of `effect` in `f`, and gives its place in `handlers`.
    pub(super) fn add_handler(&mut self, effect: &str, f: &FnDef) -> usize {
        self.handlers.push(Handler {
            effect: effect.to_string(),
            function: f.name.clone(),
            arms: Vec::new(),
            used: Uses::new(),
            performs: Performs::new(),
        });
        self.handlers.len() - 1
    }

    /// Notes that the arm `name` of the handler `nth` does what `facts` say.
    pub(super) fn add_arm(&mut self, nth: usize, name: &str, facts: &ClosureFacts, span: Span) {
        for effect in &facts.uses {
            self.note_performed(effect, Some(&By::Arms(nth)));
        }
        self.handlers[nth].arms.push(Arm {
            name: name.to_string(),
            span,
            used: facts.used.clone(),
        });
    }

    /// Runs `check` on the code that the handler `nth` is for.
    pub(super) fn check_handled<T>(&mut self, nth: usize, check: impl FnOnce(&mut Self) -> T) -> T {
        let effect = self.handlers[nth].effect.clone();
        let ((checked, performs), used) =
            self.with_uses(|checker| checker.performed_by(Some(&effect), check));
        let handler = &mut self.handlers[nth];
        (handler.used, handler.performs) = (used, performs);
        checked
    }

    /// Whether code that `performs` this calls an operation of `effect` at the same time as other
    /// code, or if `in_task` in a task. `seen` is what it looked into before.
    fn runs_at_once(
        &self,
        (performs, effect): (&Performs, &str),
        in_task: bool,
        seen: &mut Performs,
    ) -> bool {
        let mut performed = performs.iter().filter(|(e, _)| e == effect);
        performed.any(|performed| {
            let inner = match &performed.1 {
                By::Task => return true,
                By::Turn => return !in_task,
                By::Function(f) => self.performed.get(f).map(|performs| (performs, effect)),
                By::Arms(nth) => {
                    let handler = &self.handlers[*nth];
                    Some((&handler.performs, handler.effect.as_str()))
                }
            };
            let is_new = seen.insert(performed.clone());
            is_new && inner.is_some_and(|inner| self.runs_at_once(inner, in_task, seen))
        })
    }

    /// Refuses each arm that races with the code that runs it. All functions were checked before.
    pub(super) fn check_arms(&mut self) {
        let mut found = Vec::new();
        for handler in &self.handlers {
            let code = (&handler.performs, handler.effect.as_str());
            let runs = |in_task| self.runs_at_once(code, in_task, &mut Performs::new());
            if !runs(false) {
                continue;
            }
            let in_task = runs(true);
            for arm in &handler.arms {
                let is_race = |x: &&Use| {
                    x.changes()
                        || handler
                            .used
                            .iter()
                            .any(|(y, _)| y.changes() && x.is_race(y))
                };
                let race = arm.used.iter().find(is_race).map(|used| {
                    let (arm, name) = (&arm.name, &used.name);
                    let message = match used.changes() {
                        true => format!(
                            "the arm '{arm}' changes '{name}', but the handled code can run it on \
                             several threads at the same time"
                        ),
                        false => format!(
                            "the arm '{arm}' uses '{name}', which the handled code can change on \
                             another thread at the same time"
                        ),
                    };
                    let advice = format!(
                        "let the arm use a `Channel` or a copy, and '{name}' only after the `handle`"
                    );
                    (used.race_code(), message, advice)
                });
                let lent = Self::containers(&arm.used).into_iter().next();
                let lent = lent.filter(|_| in_task).map(|root| {
                    let (arm, name) = (&arm.name, root.name);
                    let message = format!(
                        "the handled code runs the arm '{arm}' in a task, which can still use \
                         '{name}' when it is freed"
                    );
                    let advice = "read what the arm needs into a variable before the `handle`";
                    ("CONCURRENT_SHARED_OWNED_HANDLE", message, advice.into())
                });
                if let Some(error) = race.or(lent) {
                    found.push((handler.function.clone(), arm.span, error));
                }
            }
        }
        let mut reported = BTreeSet::new();
        for (function, span, (code, message, advice)) in found {
            if reported.insert(span.place()) {
                self.error(code, &function, span, message, vec![advice]);
            }
        }
    }
}
