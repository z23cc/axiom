//! Closures whose captures are bound again or changed after they were made.

use super::{Allowed, Rng};
use std::collections::{BTreeMap, BTreeSet};

const HEAD: &str = r#"module changed_captures
struct P { s: str, n: u64, f: f64, i: i64 }
fn id(s: str) -> str { s }
fn cut(s: str) -> str { if s.len() > 24 { "cut" } else { s } }
fn half(x: f64) -> f64 { x / 2.0 }
fn sc(n: u64) -> f64 { if n % 2 == 1 { 1.5 } else { 2.5 } }
fn mk(n: u64) -> P { new P { s: f"p{n}", n, f: 1.5, i: -3 } }
fn more(mut p: P) { p.n += 1; }
fn add(mut v: Vec<u64>) { v.push(3); }
fn grow(mut v: Vec<u64>, x: u64) -> u64 { v.push(x); x }
fn size(v: Vec<u64>) -> u64 { v.len() }
fn sum(v: Vec<u64>) -> u64 { let mut t = 0; for i in 0..v.len() { t += v[i]; } t }
fn hu(f: fn(u64) -> u64) -> u64 { let t = 5; let s = "z"; f(t) + s.len() }
fn hs(f: fn(u64) -> str) -> str { let t = "q"; let x = f(1); let y = f(2); f"{x}{t}{y}" }
fn join(v: Vec<str>) -> str { v.join(",") }
fn hash(s: str) -> u64 { let mut a = 7; for i in 0..s.len() { a = (a * 31 + s.byte_at(i)) % 1000003; } a }
fn bits(x: f64) -> u64 { let mut n = 0; let mut y = x; let mut p = 4096.0; for i in 0..20 { n *= 2; if y >= p { y -= p; n += 1; } p /= 2.0; } n }
"#;

/// Few names, so that a new variable often hides one that a closure captured.
const NAMES: &[&str] = &["a", "b", "c", "d", "p", "v"];
const SCALARS: &[Ty] = &[Ty::Str, Ty::U64, Ty::F64, Ty::I64];

/// The longest string and the largest integer that a variable can have. A statement in a loop makes
/// a larger value small again, so nothing overflows or gets slow.
const MAX_STR: u64 = 64;
const MAX_INT: u64 = 100_000;
/// What `cut(s)` and `n % 1009` give at most. Also the limit of all elements, because two names can
/// have the same container.
const SMALL_STR: u64 = 24;
const SMALL_INT: u64 = 1008;
const MAX_LEN: u64 = 2_000;
/// The limit of the other types. It is 0, so that the limits of a sum can be added.
const NO_LIMIT: u64 = 0;
/// The interpreter stops after 50,000 steps. `hash` needs about 9 for a character.
const MAX_STEPS: u64 = 15_000;
const HASH_STEPS: u64 = 9;

#[derive(Clone, Copy, PartialEq)]
enum Ty {
    Str,
    U64,
    F64,
    I64,
    Struct,
    Strs,
    Ints,
    Floats,
}

impl Ty {
    fn is_scalar(self) -> bool {
        SCALARS.contains(&self)
    }

    fn largest(self) -> u64 {
        match self {
            Ty::Str => MAX_STR,
            Ty::U64 | Ty::I64 => MAX_INT,
            _ => NO_LIMIT,
        }
    }

    fn small(self) -> u64 {
        match self {
            Ty::Str => SMALL_STR,
            Ty::U64 | Ty::I64 => SMALL_INT,
            _ => NO_LIMIT,
        }
    }
}

#[derive(Clone)]
struct Closure {
    param: Ty,
    ret: Ty,
    /// The type of the result is the one of the argument. The checker assumes `u64` for it, and
    /// refuses a `str` or `f64` of this kind where it needs that type.
    is_guess: bool,
    /// A function cannot get a closure that runs another one, or that changes what it captured.
    can_pass: bool,
    max: u64,
    captures: BTreeSet<String>,
    is_outdated: bool,
}

#[derive(Clone)]
enum Name {
    Var {
        ty: Ty,
        mutable: bool,
        /// The largest value, or the longest string.
        max: u64,
        is_param: bool,
    },
    Closure(Closure),
}

/// What a name means here.
type Scope = BTreeMap<String, Name>;

struct Value {
    code: String,
    /// Not known for the types that need no limit.
    max: u64,
}

fn value(code: impl Into<String>, max: u64) -> Value {
    let code = code.into();
    Value { code, max }
}

struct Generator<'r> {
    rng: &'r mut Rng,
    allowed: Allowed,
    seen: BTreeSet<&'static str>,
    names: usize,
    scope: Scope,
    /// The variables of the current block.
    block_names: BTreeSet<String>,
    /// The variables and closures that the expressions since the last reset use.
    used: BTreeSet<String>,
    /// Whether they change one of them.
    changes: bool,
    /// How often the current statement runs, and an estimate of the steps of all of them.
    turns: u64,
    steps: u64,
}

pub(super) fn program(rng: &mut Rng, allowed: Allowed) -> (String, BTreeSet<&'static str>) {
    let mut g = Generator {
        rng,
        allowed,
        seen: BTreeSet::new(),
        names: 0,
        scope: Scope::new(),
        block_names: BTreeSet::new(),
        used: BTreeSet::new(),
        changes: false,
        turns: 1,
        steps: 0,
    };
    let body = g.block(2);
    let source = format!("{HEAD}fn main() -> u64 {{\nlet mut out = 1;\n{body}\nout\n}}\n");
    (source, g.seen)
}

/// `value`, or a small one instead of it if it can be larger than `max`.
fn limited(ty: Ty, value: Value, max: u64) -> String {
    match ty {
        Ty::Str if value.max > max => format!("cut({})", value.code),
        Ty::U64 | Ty::I64 if value.max > max => format!("({}) % 1009", value.code),
        _ => value.code,
    }
}

/// `f"{a}{b}"`. The text of a literal needs no hole.
fn joined(a: &str, b: &str) -> String {
    let part = |code: &str| {
        let literal = code
            .strip_prefix('"')
            .and_then(|text| text.strip_suffix('"'));
        match literal {
            Some(text) if !text.contains(['"', '\\', '{', '}']) => text.to_string(),
            _ => format!("{{{}}}", code.replace('\\', r"\\").replace('"', r#"\""#)),
        }
    };
    format!("f\"{}{}\"", part(a), part(b))
}

impl Generator<'_> {
    fn vars(scope: &Scope, is_wanted: impl Fn(Ty, bool) -> bool) -> Vec<(&String, Ty, u64)> {
        let vars = scope.iter().filter_map(|(name, what)| match what {
            Name::Var {
                ty, mutable, max, ..
            } if is_wanted(*ty, *mutable) => Some((name, *ty, *max)),
            _ => None,
        });
        vars.collect()
    }

    fn var(&mut self, scope: &Scope, ty: Ty) -> Option<Value> {
        let vars = Self::vars(scope, |other, _| other == ty);
        let (name, _, max) = self.rng.pick(&vars)?;
        self.used.insert(name.to_string());
        Some(value(name.as_str(), *max))
    }

    /// Text for a hole of an f-string. The engines do not format every `f64` in the same way.
    fn hole(&mut self, scope: &Scope) -> Value {
        let vars = Self::vars(scope, |ty, _| ty.is_scalar() && ty != Ty::F64);
        match self.rng.pick(&vars) {
            Some((name, ty, max)) => {
                self.used.insert(name.to_string());
                value(name.as_str(), if *ty == Ty::Str { *max } else { 21 })
            }
            None => value(self.rng.range(0, 9).to_string(), 1),
        }
    }

    fn limited_expr(&mut self, scope: &Scope, ty: Ty, depth: u64, max: u64) -> String {
        let value = self.expr(scope, ty, depth);
        limited(ty, value, max)
    }

    fn list(&mut self, scope: &Scope, elem: Ty, depth: u64) -> (String, u64) {
        // The checker does not know that `[x]` has the type `Vec<str>` for a parameter `x`.
        let mut typed = scope.clone();
        typed.retain(|_, what| !matches!(what, Name::Var { is_param: true, .. }));
        let len = self.rng.range(1, 4);
        let elems: Vec<String> = (0..len)
            .map(|_| self.limited_expr(&typed, elem, depth, elem.small()))
            .collect();
        (format!("[{}]", elems.join(", ")), len)
    }

    fn expr(&mut self, scope: &Scope, ty: Ty, depth: u64) -> Value {
        if (ty != Ty::Struct || self.allowed.second_names)
            && self.rng.percent(50)
            && let Some(mut var) = self.var(scope, ty)
        {
            if ty == Ty::Struct {
                self.seen.insert("second name");
            } else if !ty.is_scalar() {
                self.seen.insert("copy");
                var.code += ".clone()";
            }
            return var;
        }
        let inner = depth.saturating_sub(1);
        // A few tries, because not every form is possible here.
        for _ in 0..4 {
            if let Some(value) = self.compound(scope, ty, depth, inner) {
                return value;
            }
        }
        match ty {
            Ty::Str => value(format!("\"{}\"", self.rng.word(&["k", "l", "m", "n"])), 1),
            Ty::U64 => value(self.rng.range(1, 9).to_string(), 8),
            Ty::F64 => value(self.rng.word(&["1.5", "2.25"]), 0),
            Ty::I64 => value(format!("(-{})", self.rng.range(1, 9)), 8),
            Ty::Struct => value(
                format!("mk({})", self.limited_expr(scope, Ty::U64, 0, MAX_INT)),
                0,
            ),
            Ty::Strs => value(self.list(scope, Ty::Str, inner).0, 0),
            Ty::Ints => value(self.list(scope, Ty::U64, inner).0, 0),
            Ty::Floats => value(self.list(scope, Ty::F64, inner).0, 0),
        }
    }

    fn compound(&mut self, scope: &Scope, ty: Ty, depth: u64, inner: u64) -> Option<Value> {
        let form = self.rng.range(0, 10);
        if form < 4 {
            return self.part(scope, ty);
        }
        if depth == 0 {
            return None;
        }
        Some(match ty {
            Ty::Str => match form {
                4 | 5 => {
                    let hole = self.hole(scope);
                    let start = self.rng.word(&["g", "h"]);
                    value(format!(r#"f"{start}{{{}}}""#, hole.code), hole.max + 1)
                }
                6 | 7 => {
                    let (a, b) = (self.expr(scope, ty, inner), self.expr(scope, ty, 0));
                    value(joined(&a.code, &b.code), a.max + b.max)
                }
                8 => {
                    let (list, len) = self.list(scope, ty, inner);
                    value(format!("join({list})"), len * (SMALL_STR + 1))
                }
                _ => value(format!("id(\"{}\")", self.rng.word(&["x", "y", "z"])), 1),
            },
            Ty::U64 => match form {
                4..=6 => {
                    let (a, b) = (self.expr(scope, ty, inner), self.expr(scope, ty, 0));
                    value(format!("({} + {})", a.code, b.code), a.max + b.max)
                }
                7 => {
                    let a = self.expr(scope, ty, 0);
                    value(format!("({} / 2) * 3", a.code), a.max * 2)
                }
                _ => {
                    let s = self.expr(scope, Ty::Str, inner);
                    // The checker refuses `x.len()` for the parameter of `let g = |x| ..`, whose
                    // type it does not know.
                    let is_param =
                        matches!(scope.get(&s.code), Some(Name::Var { is_param: true, .. }));
                    let code = match is_param {
                        true => format!("f\"{{{}}}\".len()", s.code),
                        false => format!("{}.len()", s.code),
                    };
                    value(code, s.max)
                }
            },
            Ty::F64 => match form {
                4 | 5 => {
                    let x = self.expr(scope, ty, inner).code;
                    let is_param =
                        |what: &Name| matches!(what, Name::Var { is_param, .. } if *is_param);
                    // The checker takes a parameter `x` for `u64`, but not `x + 1.5`.
                    let plus = if scope.values().any(is_param) {
                        " + 1.5"
                    } else {
                        ""
                    };
                    value(format!("half({x}{plus})"), 0)
                }
                6 | 7 => {
                    let (a, b) = (self.expr(scope, ty, inner), self.expr(scope, ty, 0));
                    value(format!("({} + {})", a.code, b.code), 0)
                }
                8 => {
                    let (a, b) = (self.expr(scope, ty, 0), self.expr(scope, Ty::U64, 0));
                    value(format!("({} * {})", a.code, b.code), 0)
                }
                _ => value(format!("sc({})", self.expr(scope, Ty::U64, 0).code), 0),
            },
            Ty::I64 => {
                let (a, b) = (self.expr(scope, ty, inner), self.expr(scope, ty, 0));
                value(format!("({} + {})", a.code, b.code), a.max + b.max)
            }
            _ => return None,
        })
    }

    /// A field of a struct or an element of a container.
    fn part(&mut self, scope: &Scope, ty: Ty) -> Option<Value> {
        let elems = match ty {
            Ty::Str => Ty::Strs,
            Ty::U64 => Ty::Ints,
            Ty::F64 => Ty::Floats,
            _ => Ty::Struct,
        };
        if elems == Ty::Struct || self.rng.percent(50) {
            let (field, max) = match ty {
                Ty::Str => ("s", MAX_STR),
                // A closure or `more` can add to it in each turn.
                Ty::U64 => ("n", 1_000 * MAX_INT),
                Ty::F64 => ("f", 0),
                Ty::I64 => ("i", 3),
                _ => return None,
            };
            let p = self.var(scope, Ty::Struct)?.code;
            return Some(value(format!("{p}.{field}"), max));
        }
        let v = self.var(scope, elems)?.code;
        Some(match self.rng.range(0, 5) {
            0 if ty == Ty::U64 => value(format!("{v}.len()"), MAX_LEN),
            1 if ty == Ty::U64 => value(self.size(&v), MAX_LEN),
            2 if ty == Ty::U64 => value(format!("sum({v})"), MAX_LEN * SMALL_INT),
            _ => value(format!("{v}[0]"), ty.small()),
        })
    }

    /// The length of `v` by a function that has it as a parameter.
    fn size(&self, v: &str) -> String {
        // `optimize_module` moves `size(v)` out of a `for` loop, although a closure that the body
        // calls changes `v`: `let h = |x| grow(mut v, x); for i in 0..3 { let n = h(size(v)); }`
        // (an open bug; native code is right, because closures are functions there before that).
        if self.turns > 1 && self.allowed.closures_change_captures {
            format!("{v}.len()")
        } else {
            format!("size({v})")
        }
    }

    fn block(&mut self, depth: u64) -> String {
        let mut code = Vec::new();
        let outer_names = std::mem::take(&mut self.block_names);
        for _ in 0..self.rng.range(4, 11) {
            if !self.has_time_for(40) {
                break;
            }
            // Some kinds of statements are not possible here.
            let stmt = (0..4).find_map(|_| match self.rng.range(0, 100) {
                0..=27 => Some(self.let_var()),
                28..=49 => Some(self.let_closure()),
                50..=67 => self.call(),
                68..=85 => self.change(),
                86..=92 if depth > 0 => Some(self.nested_loop(depth)),
                _ if depth > 0 => Some(self.nested_if(depth)),
                _ => None,
            });
            code.extend(stmt);
        }
        self.block_names = outer_names;
        self.observe(&mut code);
        code.join("\n")
    }

    /// Adds `steps` in each turn, if there is time for them. Loops leave some for what is after them.
    fn has_time_for(&mut self, steps: u64) -> bool {
        let all = self.steps + self.turns * steps;
        let has_time = all
            < if self.turns > 1 {
                MAX_STEPS / 2
            } else {
                MAX_STEPS
            };
        if has_time {
            self.steps = all;
        }
        has_time
    }

    /// Mixes the variables into `out`.
    fn observe(&mut self, code: &mut Vec<String>) {
        let scope = self.scope.clone();
        let mut holes: Vec<_> = Self::vars(&scope, |ty, _| ty.is_scalar() && ty != Ty::F64);
        let mut text = String::new();
        for _ in 0..holes.len().min(4) {
            let nth = self.rng.range(0, holes.len() as u64) as usize;
            let (name, ty, max) = holes.swap_remove(nth);
            let len = if ty == Ty::Str { max } else { 7 };
            if self.has_time_for((len + 1) * HASH_STEPS) {
                text.push_str(&format!("{{{name}}} "));
            }
        }
        if !text.is_empty() {
            code.push(format!(r#"out = (out * 31 + hash(f"{text}")) % 1000003;"#));
        }
        for (name, ty, _) in Self::vars(&scope, |ty, _| ty == Ty::F64 || !ty.is_scalar()) {
            let (steps, seen) = match ty {
                Ty::F64 => (250, format!("bits({name})")),
                Ty::Strs => (4 * SMALL_STR * HASH_STEPS, format!("hash(join({name}))")),
                Ty::Ints => (
                    100,
                    format!("{} + {name}[0] + sum({name})", self.size(name)),
                ),
                Ty::Floats => (250, format!("{name}.len() + bits({name}[0])")),
                _ => (10, format!("{name}.s.len() + {name}.n")),
            };
            if self.has_time_for(steps) {
                code.push(format!("out = (out * 31 + {seen}) % 1000003;"));
            }
        }
    }

    /// The name gets a new value or a new meaning.
    fn outdate(&mut self, name: &str) {
        for what in self.scope.values_mut() {
            if let Name::Closure(closure) = what {
                closure.is_outdated |= closure.captures.contains(name);
            }
        }
    }

    fn bind(&mut self, name: &str, ty: Ty, max: u64) {
        self.outdate(name);
        let what = Name::Var {
            ty,
            mutable: true,
            max: max.max(ty.small()),
            is_param: false,
        };
        self.scope.insert(name.into(), what);
    }

    /// `let mut name = value;`, where a closure call in the value can hide its type.
    fn let_mut(&mut self, name: &str, ty: Ty, value: Value) -> String {
        let max = if value.max > ty.largest() {
            ty.small()
        } else {
            value.max
        };
        let mut code = limited(ty, value, max);
        // `let v = v;` hides a name of the same block for good, so it needs no copy.
        if code.strip_suffix(".clone()") == Some(name) && self.block_names.contains(name) {
            code = name.into();
        }
        self.block_names.insert(name.into());
        self.bind(name, ty, max);
        let declared = if ty == Ty::I64 { ": i64" } else { "" };
        format!("let mut {name}{declared} = {code};")
    }

    fn let_var(&mut self) -> String {
        use Ty::*;
        let types = [
            Str, Str, U64, F64, I64, Struct, Struct, Strs, Ints, Ints, Ints, Floats,
        ];
        let ty = self.rng.pick(&types).copied().unwrap_or(Str);
        let scope = self.scope.clone();
        let value = self.expr(&scope, ty, 2);
        let name = self.rng.word(NAMES);
        self.let_mut(name, ty, value)
    }

    fn closures(scope: &Scope, is_wanted: impl Fn(&Closure) -> bool) -> Vec<(String, Closure)> {
        let closures = scope.iter().filter_map(|(name, what)| match what {
            Name::Closure(closure) if is_wanted(closure) => Some((name.clone(), closure.clone())),
            _ => None,
        });
        closures.collect()
    }

    /// `closure(arg)` with something of the same type, which the checker always knows.
    fn call_and_more(&mut self, scope: &Scope, name: &str, closure: &Closure) -> Value {
        let arg = self.limited_expr(scope, closure.param, 0, closure.param.largest());
        let more = self.expr(scope, closure.ret, 0);
        let max = closure.max + more.max;
        value(
            match closure.ret {
                Ty::Str => joined(&format!("{name}({arg})"), &more.code),
                _ => format!("({name}({arg}) + {})", more.code),
            },
            max,
        )
    }

    fn let_closure(&mut self) -> String {
        self.names += 1;
        let numbered = format!("g{}", self.names);
        let name = self
            .rng
            .pick(&[numbered.as_str(), "g", "h"])
            .map(|name| name.to_string());
        let name = name.unwrap_or(numbered);
        let param_ty = *self
            .rng
            .pick(&[&[Ty::U64, Ty::U64], SCALARS].concat())
            .unwrap_or(&Ty::U64);
        let mut params = vec!["x".to_string(), "y".into()];
        params.extend(
            Self::vars(&self.scope, |_, _| true)
                .iter()
                .take(3)
                .map(|var| var.0.clone()),
        );
        let param = self.rng.pick(&params).cloned().unwrap_or_default();

        let mut scope = self.scope.clone();
        let what = Name::Var {
            ty: param_ty,
            mutable: false,
            max: param_ty.largest(),
            is_param: true,
        };
        scope.insert(param.clone(), what);
        self.used.clear();
        self.changes = false;
        let (body, ret, is_guess) = self.closure_body(&scope, &param, param_ty);
        let mut captures = std::mem::take(&mut self.used);
        captures.remove(&param);
        let runs_closure =
            (captures.iter()).any(|used| matches!(scope.get(used), Some(Name::Closure(_))));
        if runs_closure {
            self.seen.insert("closure that calls a closure");
        }
        self.outdate(&name);
        let closure = Closure {
            param: param_ty,
            ret,
            is_guess,
            can_pass: param_ty == Ty::U64 && !runs_closure && !self.changes,
            max: body.max,
            captures,
            is_outdated: false,
        };
        self.scope.insert(name.clone(), Name::Closure(closure));
        format!("let {name} = |{param}| {};", body.code)
    }

    /// The body, its type, and whether the checker only guesses that.
    fn closure_body(&mut self, scope: &Scope, x: &str, param: Ty) -> (Value, Ty, bool) {
        let largest = param.largest();
        match self.rng.range(0, 100) {
            0..=9 => return (value(x, largest), param, param != Ty::U64),
            // Not for `str`: a closure without types puts it into a vector of `u64` (an open bug).
            10..=17 if param != Ty::Str => {
                let w = self.rng.word(&["w", "v"]);
                let code =
                    format!("if {x} == {x} {{ let {w} = [{x}, {x}]; {w}[1] }} else {{ {x} }}");
                return (value(code, largest), param, param != Ty::U64);
            }
            18..=44 if param == Ty::U64 => {
                if let Some(body) = self.changing_body(scope, x) {
                    return (body, Ty::U64, false);
                }
            }
            _ => {}
        }
        let ret = self.rng.pick(SCALARS).copied().unwrap_or(Ty::U64);
        let closures = Self::closures(scope, |closure| closure.ret == ret);
        let inner = self
            .rng
            .pick(&closures)
            .cloned()
            .filter(|_| self.rng.percent(40));
        let mut is_guess = false;
        let body = match inner {
            Some((name, closure)) => {
                self.used.insert(name.clone());
                is_guess = closure.is_guess;
                self.call_and_more(scope, &name, &closure)
            }
            None => self.expr(scope, ret, 2),
        };
        // `x` alone, or a sum of it, has the type of the argument.
        let uses_param = self.used.contains(x) && param == ret;
        is_guess = match ret {
            Ty::Str => body.code == x,
            _ => is_guess || uses_param,
        };
        (body, ret, is_guess && ret != Ty::U64)
    }

    /// A push or a new element changes the captured container. A new value for a captured name or
    /// a field is only there in that call.
    fn changing_body(&mut self, scope: &Scope, x: &str) -> Option<Value> {
        if !self.allowed.closures_change_captures {
            return None;
        }
        let vars = Self::vars(scope, |ty, mutable| {
            mutable && matches!(ty, Ty::Ints | Ty::Struct)
        });
        let (name, ty, _) = *self.rng.pick(&vars)?;
        self.used.insert(name.clone());
        self.changes = true;
        self.seen.insert("closure that changes its capture");
        let (then, max) = match self.rng.range(0, 5) {
            _ if ty == Ty::Struct => (format!("{name}.n += {x}; {name}.n"), 1_001 * MAX_INT),
            0 => (format!("{name}.push({x}); {name}.len()"), MAX_LEN),
            1 => return Some(value(format!("grow(mut {name}, {x} % 99)"), 98)),
            2 => (format!("{name}[0] = {x}; size({name})"), MAX_LEN),
            3 if x != "w" => {
                self.seen.insert("copy");
                (format!("let mut w = {name}.clone(); w.push({x}); {x}"), 98)
            }
            _ => (format!("{name} = [{x}, 4]; {name}.push(1); {x}"), 98),
        };
        Some(value(format!("if {x} < 99 {{ {then} }} else {{ 0 }}"), max))
    }

    fn call(&mut self) -> Option<String> {
        let mut closures = Self::closures(&self.scope, |closure| closure.is_outdated);
        if closures.is_empty() || self.rng.percent(30) {
            closures = Self::closures(&self.scope, |_| true);
        }
        let (name, closure) = self.rng.pick(&closures)?.clone();
        if closure.is_outdated {
            self.seen.insert("call after the capture got a new value");
        }
        self.names += 1;
        let numbered = format!("r{}", self.names);
        let result = self
            .rng
            .pick(&[numbered.as_str(), "a", "b", "c"])
            .map(|name| name.to_string())?;
        let value = if closure.can_pass && closure.ret == Ty::Str && self.rng.percent(40) {
            self.seen.insert("closure passed to a function");
            value(format!("hs({name})"), closure.max * 2 + 1)
        } else if closure.can_pass && closure.ret == Ty::U64 && self.rng.percent(40) {
            self.seen.insert("closure passed to a function");
            value(format!("hu({name})"), closure.max + 1)
        } else {
            let scope = self.scope.clone();
            if closure.is_guess && closure.ret != Ty::I64 {
                self.call_and_more(&scope, &name, &closure)
            } else {
                let arg = self.limited_expr(&scope, closure.param, 0, closure.param.largest());
                value(format!("{name}({arg})"), closure.max)
            }
        };
        Some(self.let_mut(&result, closure.ret, value))
    }

    /// Changes a variable that closures can have captured.
    fn change(&mut self) -> Option<String> {
        let scope = self.scope.clone();
        let vars = Self::vars(&scope, |_, mutable| mutable);
        let closures = Self::closures(&scope, |_| true);
        let is_captured =
            |name: &String| (closures.iter()).any(|(_, closure)| closure.captures.contains(name));
        let captured: Vec<_> = (vars.iter().copied())
            .filter(|(name, ..)| is_captured(name))
            .collect();
        let vars = if captured.is_empty() || self.rng.percent(30) {
            vars
        } else {
            captured
        };
        let (name, ty, max) = *self.rng.pick(&vars)?;
        let form = self.rng.range(0, 5);
        if form == 4 && !ty.is_scalar() && (ty != Ty::Struct || self.allowed.second_names) {
            let same = Self::vars(&scope, |other, _| other == ty);
            let from = self.rng.pick(&same).map(|var| var.0);
            let from = from.filter(|from| *from != name)?;
            self.outdate(name);
            if ty != Ty::Struct {
                self.seen.insert("copy by assignment");
                return Some(format!("{name} = {from}.clone();"));
            }
            self.seen.insert("second name by assignment");
            return Some(format!("{name} = {from};"));
        }
        self.outdate(name);
        if ty.is_scalar() {
            let value = self.limited_expr(&scope, ty, 1, max);
            return Some(format!("{name} = {value};"));
        }
        let elem = match ty {
            Ty::Struct => {
                return Some(match form {
                    0 => format!(
                        "{name}.s = {};",
                        self.limited_expr(&scope, Ty::Str, 0, MAX_STR)
                    ),
                    1 => format!(
                        "{name}.n = {};",
                        self.limited_expr(&scope, Ty::U64, 0, MAX_INT)
                    ),
                    2 => format!("more(mut {name});"),
                    _ => format!(
                        "{name} = mk({});",
                        self.limited_expr(&scope, Ty::U64, 0, MAX_INT)
                    ),
                });
            }
            Ty::Strs => Ty::Str,
            Ty::Floats => Ty::F64,
            _ => Ty::U64,
        };
        Some(match form {
            0 | 1 => format!(
                "{name}.push({});",
                self.limited_expr(&scope, elem, 0, elem.small())
            ),
            2 if ty == Ty::Ints => format!("add(mut {name});"),
            3 => format!(
                "{name}[0] = {};",
                self.limited_expr(&scope, elem, 0, elem.small())
            ),
            _ => format!("{name} = {};", self.list(&scope, elem, 0).0),
        })
    }

    fn nested_loop(&mut self, depth: u64) -> String {
        let names = [NAMES, &["i"]].concat();
        let i = self.rng.word(&names);
        let before = self.scope.clone();
        self.bind(i, Ty::U64, 2);
        if let Some(Name::Var { mutable, .. }) = self.scope.get_mut(i) {
            *mutable = false;
        }
        self.turns *= 3;
        let body = self.block(depth - 1);
        self.turns /= 3;
        self.scope = before;
        format!("for {i} in 0..3 {{\n{body}\n}}")
    }

    fn nested_if(&mut self, depth: u64) -> String {
        let scope = self.scope.clone();
        let (a, b) = (self.expr(&scope, Ty::U64, 0), self.expr(&scope, Ty::U64, 0));
        let body = self.block(depth - 1);
        self.scope = scope;
        format!("if {} > {} {{\n{body}\n}}", a.code, b.code)
    }
}
