//! Containers that loops, branches and early exits move, share, capture, send and iterate.

use super::{Allowed, Rng};
use std::collections::{BTreeMap, BTreeSet};

/// A `Vec` has three elements or more, and so the indexes 0 to 2 are always in bounds.
const HEAD: &str = r#"module ownership_moves
struct H { v: Vec<u64>, k: u64 }
enum Q { A { v: Vec<u64> }, N { n: u64 }, B }
fn mk(n: u64) -> Vec<u64> { [n, n + 1, n + 2] }
fn mks(n: u64) -> Vec<str> { [f"a{n}", "bc"] }
fn mkh(n: u64) -> H { new H { v: mk(n), k: n } }
fn mkq(n: u64) -> Q { if n % 3 == 0 { Q.B } else if n % 3 == 1 { new Q.N { n } } else { new Q.A { v: mk(n) } } }
fn ofq(q: Q) -> u64 { match q { Q.A as p => p.v.len() + p.v[0], Q.N as p => p.n, Q.B => 5 } }
fn eat(take v: Vec<u64>) -> u64 { v.len() + v[0] }
fn eath(take h: H) -> u64 { h.v.len() + h.k }
"#;

/// A closure can make a `Vec` this long, which is enough for new memory to be allocated.
const MAX_LEN: u64 = 12;
/// Statements that one of the three calls of `body` can run, each up to about 20 steps. The
/// interpreter stops after 50,000 steps.
const MAX_COST: u64 = 450;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Num,
    Vec,
    Struct,
    Enum,
    Closure,
    Str,
    Strs,
    /// Not a variable of the program: what a `for` loop reads.
    Iterated,
}

#[derive(Clone)]
struct Var {
    id: usize,
    name: String,
    kind: Kind,
    mutable: bool,
    /// How many arenas are around its declaration.
    arenas: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Exit {
    Continue,
    Break,
    Return,
}

type Pairs = BTreeSet<(usize, usize)>;

/// The same facts as `Moves` in the checker.
#[derive(Clone, Default)]
struct Moves {
    /// `true` if the value was moved by this name, and not by another one.
    moved: BTreeMap<usize, bool>,
    shared: Pairs,
}

impl Moves {
    fn set_value(&mut self, var: usize, others: &BTreeSet<usize>) {
        self.shared.retain(|(a, b)| *a != var && *b != var);
        self.moved.remove(&var);
        for other in others.iter().filter(|other| **other != var) {
            self.shared.insert((var, *other));
            self.shared.insert((*other, var));
        }
    }

    fn join(&mut self, path: &Moves) {
        for (var, direct) in &path.moved {
            *self.moved.entry(*var).or_default() |= direct;
        }
        self.shared.extend(&path.shared);
    }
}

fn others(pairs: &Pairs, var: usize) -> impl Iterator<Item = usize> + '_ {
    pairs.range((var, 0)..=(var, usize::MAX)).map(|(_, b)| *b)
}

struct Loop {
    /// The variables in `scope` before this one are from outside of the loop.
    base: usize,
    /// All pairs of variables from outside that share a value at some point of the body: a later
    /// turn starts with them.
    pairs: Pairs,
    /// The variables from outside that lose their value at some point of the body.
    emptied: BTreeSet<usize>,
    exits: Vec<Moves>,
}

/// The variable to move, and what to do about the others that have the same value.
struct Take {
    var: Var,
    emptied: BTreeSet<usize>,
    in_all_turns: BTreeSet<usize>,
    /// Variables from before the loop that need a new value for its next turn.
    refill: Vec<Var>,
}

struct Generator<'r> {
    rng: &'r mut Rng,
    allowed: Allowed,
    seen: BTreeSet<&'static str>,
    names: usize,
    scope: Vec<Var>,
    moves: Moves,
    loops: Vec<Loop>,
    /// All variables that got the value of another one, also if that has a new value now.
    sources: Pairs,
    arenas: usize,
    /// Closures that captured the old value of a variable that has a new one.
    outdated: BTreeSet<usize>,
    /// Closures by the containers that they read or change.
    captures: BTreeMap<usize, usize>,
    /// Containers that a closure changes.
    changed_by_closures: BTreeSet<usize>,
    /// Containers that the `for` loops around the current statement go through. Nothing changes them.
    iterated: Vec<usize>,
    /// How often the current statement runs, and the sum of that for all of them.
    turns: u64,
    cost: u64,
}

pub(super) fn program(rng: &mut Rng, allowed: Allowed) -> (String, BTreeSet<&'static str>) {
    let mut g = Generator {
        rng,
        allowed,
        seen: BTreeSet::new(),
        names: 0,
        scope: Vec::new(),
        moves: Moves::default(),
        loops: Vec::new(),
        sources: Pairs::new(),
        arenas: 0,
        outdated: BTreeSet::new(),
        captures: BTreeMap::new(),
        changed_by_closures: BTreeSet::new(),
        iterated: Vec::new(),
        turns: 1,
        cost: 0,
    };
    let mut body = Vec::new();
    for _ in 0..2 {
        g.stmt(0, &mut body);
    }
    let (turns, stmts) = (g.rng.range(3, 7), g.rng.range(4, 9));
    g.for_range(0, turns, stmts, &mut body);
    // What the loop left in the variables.
    for _ in 0..3 {
        body.push(g.usage());
    }
    // `j` takes the memory of what was freed too early.
    let source = format!(
        r#"{HEAD}fn body() -> u64 uses {{ Task }} {{
let ch = Channel<Q>.new();
let mut t = 0;
let mut os = "z";
{}
let j = [77, 88, 99];
let j2 = f"{{j[0]}}{{t}}";
t * 100 + os.len() * 10 + j[1] % 10 + j2.len()
}}
fn main() -> u64 uses {{ Task }} {{
let mut a = 0;
for r in 0..3 {{ a = a * 7 + body() % 100003; }}
a
}}
"#,
        body.join("\n")
    );
    (source, g.seen)
}

impl Generator<'_> {
    fn declare(&mut self, prefix: &str, kind: Kind, mutable: bool) -> String {
        self.names += 1;
        let name = format!("{prefix}{}", self.names);
        self.scope.push(Var {
            id: self.names,
            name: name.clone(),
            kind,
            mutable,
            arenas: self.arenas,
        });
        name
    }

    fn usable(&self, kind: Kind) -> Vec<Var> {
        let there = |var: &&Var| var.kind == kind && !self.moves.moved.contains_key(&var.id);
        self.scope.iter().filter(there).cloned().collect()
    }

    fn any(&mut self, kind: Kind) -> Option<Var> {
        let vars = self.usable(kind);
        self.rng.pick(&vars).cloned()
    }

    fn call(&mut self, closure: &Var) {
        if self.outdated.contains(&closure.id) {
            self.seen.insert("call after the capture got a new value");
        }
    }

    fn num(&mut self) -> String {
        let small = self.rng.range(0, 7);
        match self.rng.range(0, 8) {
            0 => small.to_string(),
            1 => "t % 7".into(),
            2 | 3 => match self.any(Kind::Num) {
                Some(x) => x.name,
                None => small.to_string(),
            },
            4 | 5 => match self.any(Kind::Vec) {
                Some(v) if self.rng.percent(50) => {
                    format!("{}[{}]", v.name, self.rng.range(0, 3))
                }
                Some(v) => format!("{}.len()", v.name),
                None => "t % 7".into(),
            },
            _ => match self.any(Kind::Closure) {
                Some(g) => {
                    self.call(&g);
                    format!("{}({})", g.name, self.rng.word(&["1", "2", "t % 5"]))
                }
                None => small.to_string(),
            },
        }
    }

    fn cond(&mut self) -> String {
        let (n, divisor) = (self.num(), self.rng.range(2, 5));
        format!("{n} % {divisor} == {}", self.rng.range(0, 2))
    }

    /// A statement that only reads.
    fn usage(&mut self) -> String {
        self.cost += self.turns;
        let a = self.num();
        match self.rng.range(0, 8) {
            0 => return format!(r#"t += f"{{{a}}}x".len();"#),
            1 => {
                return format!(
                    "t += match {} {{ 1 => {a}, 2 => {}, _ => 3 }};",
                    self.num(),
                    self.num()
                );
            }
            2 => {
                let p = self.declare("p", Kind::Struct, false);
                return format!("let {p} = new H {{ v: [1, 2], k: {a} }}; t += {p}.k;");
            }
            3 => {
                if let Some(h) = self.any(Kind::Struct) {
                    self.seen.insert("container in a struct");
                    return format!("t += {0}.v[1] + {0}.k;", h.name);
                }
            }
            4 => {
                if let Some(s) = self.any(Kind::Str) {
                    return format!("t += {}.len();", s.name);
                }
            }
            5 => {
                if let Some(l) = self.any(Kind::Strs) {
                    return format!("t += {}[0].len();", l.name);
                }
            }
            6 => {
                if let Some(q) = self.any(Kind::Enum) {
                    return format!("t += ofq({});", q.name);
                }
            }
            _ => {}
        }
        format!("t += {a};")
    }

    fn position(&self, id: usize) -> Option<usize> {
        self.scope.iter().position(|var| var.id == id)
    }

    /// What can share a value with one of `vars` in any turn of a loop around the current place, and
    /// whether that is more than in this turn. In `let w = v; v = u;`, `w` has the value of `u` in
    /// the next turn.
    fn in_all_turns(&self, vars: &BTreeSet<usize>) -> (BTreeSet<usize>, bool) {
        let mut all = vars.clone();
        let mut is_more = false;
        let mut to_visit: Vec<usize> = vars.iter().copied().collect();
        while let Some(var) = to_visit.pop().filter(|_| !self.loops.is_empty()) {
            for around in &self.loops {
                for other in others(&around.pairs, var) {
                    is_more = true;
                    if all.insert(other) {
                        to_visit.push(other);
                    }
                }
            }
            to_visit.extend(others(&self.sources, var).filter(|source| all.insert(*source)));
        }
        (all, is_more)
    }

    /// How `var` can be moved. With `exit`, the path leaves the loop right after that.
    fn plan(&self, var: &Var, exit: Option<Exit>) -> Option<Take> {
        let mut emptied: BTreeSet<usize> = others(&self.moves.shared, var.id).collect();
        emptied.insert(var.id);
        let (in_all_turns, is_more) = self.in_all_turns(&emptied);
        if is_more {
            emptied = in_all_turns.clone();
        }
        emptied.remove(&var.id);
        let mut refill = Vec::new();
        let inner = self.loops.last().map_or(0, |innermost| innermost.base);
        match exit {
            Some(Exit::Return) => {}
            Some(Exit::Break) => {
                let around = self
                    .loops
                    .iter()
                    .rev()
                    .nth(1)
                    .map_or(0, |around| around.base);
                let is_inside = |id: usize| self.position(id).is_none_or(|at| at >= around);
                if !is_inside(var.id) || !emptied.iter().all(|id| is_inside(*id)) {
                    return None;
                }
            }
            Some(Exit::Continue) | None => {
                if self.position(var.id)? < inner {
                    return None;
                }
                for at in emptied.iter().filter_map(|id| self.position(*id)) {
                    let other = &self.scope[at];
                    if at >= inner {
                        continue;
                    }
                    if other.kind != Kind::Vec
                        || !other.mutable
                        || other.arenas != self.arenas
                        || self.iterated.contains(&other.id)
                    {
                        return None;
                    }
                    refill.push(other.clone());
                }
            }
        }
        let var = var.clone();
        Some(Take {
            var,
            emptied,
            in_all_turns,
            refill,
        })
    }

    fn take(&mut self, kinds: &[Kind], exit: Option<Exit>) -> Option<Take> {
        let vars = kinds.iter().flat_map(|kind| self.usable(*kind));
        let mut takes: Vec<Take> = vars.filter_map(|var| self.plan(&var, exit)).collect();
        if takes.is_empty() {
            return None;
        }
        // What is only used by its own name is easy to move.
        if takes.iter().any(|take| !take.emptied.is_empty()) && self.rng.percent(60) {
            takes.retain(|take| !take.emptied.is_empty());
        }
        let nth = self.rng.range(0, takes.len() as u64) as usize;
        let take = takes.swap_remove(nth);
        let ids = || take.in_all_turns.iter().copied();
        for around in &mut self.loops {
            let outside = &self.scope[..around.base];
            let is_outside = |id: &usize| outside.iter().any(|var| var.id == *id);
            around.emptied.extend(ids().filter(is_outside));
        }
        for other in &take.emptied {
            self.moves.moved.entry(*other).or_insert(false);
        }
        self.moves.moved.insert(take.var.id, true);
        self.seen.insert("take");
        if !take.emptied.is_empty() {
            self.seen.insert("take of a shared value");
        }
        Some(take)
    }

    /// `t += eat(take v);` and new values for the variables that the next turn needs.
    fn eat(&mut self, kinds: &[Kind], exit: Option<Exit>) -> Option<String> {
        let take = self.take(kinds, exit)?;
        let callee = if take.var.kind == Kind::Struct {
            "eath"
        } else {
            "eat"
        };
        let mut code = format!("t += {callee}(take {});", take.var.name);
        code.push_str(&self.refill(take.refill));
        Some(code)
    }

    fn refill(&mut self, vars: Vec<Var>) -> String {
        let mut code = String::new();
        for var in vars {
            code.push_str(&format!(" {} = mk({});", var.name, self.num()));
            self.new_value(&var);
        }
        code
    }

    fn new_value(&mut self, var: &Var) {
        self.moves.set_value(var.id, &BTreeSet::new());
        self.outdate(var.id);
    }

    fn outdate(&mut self, var: usize) {
        let closures = self
            .captures
            .iter()
            .filter(|(_, captured)| **captured == var);
        self.outdated.extend(closures.map(|(closure, _)| *closure));
    }

    /// Variables that can get a new container here.
    fn assignable(&self) -> Vec<Var> {
        let can = |var: &&Var| {
            var.kind == Kind::Vec
                && var.mutable
                && var.arenas == self.arenas
                && !self.iterated.contains(&var.id)
                && self.moves.moved.get(&var.id) != Some(&true)
        };
        self.scope.iter().filter(can).cloned().collect()
    }

    /// `to` gets the value of `from`. `false` if an earlier `take` in the body of a loop would then
    /// move that value in the next turn.
    fn share(&mut self, to: usize, from: usize) -> bool {
        let mut group: BTreeSet<usize> = others(&self.moves.shared, from).collect();
        group.insert(from);
        let (mut in_all_turns, is_more) = self.in_all_turns(&group);
        let shared = if is_more { &in_all_turns } else { &group }.clone();
        in_all_turns.extend(self.in_all_turns(&BTreeSet::from([to])).0);
        let outside =
            |id: usize, around: &Loop| self.position(id).is_some_and(|at| at < around.base);
        let mut new_pairs = Vec::new();
        for around in self.loops.iter().filter(|around| outside(to, around)) {
            let pairs: Vec<usize> = (shared.iter().copied())
                .filter(|other| *other != to && outside(*other, around))
                .collect();
            if !pairs.is_empty() && !around.emptied.is_disjoint(&in_all_turns) {
                return false;
            }
            new_pairs.push(pairs);
        }
        let position = self.position(to);
        let around =
            (self.loops.iter_mut()).filter(|around| position.is_some_and(|at| at < around.base));
        for (around, pairs) in around.zip(new_pairs) {
            for other in pairs {
                around.pairs.extend([(to, other), (other, to)]);
            }
        }
        self.moves.set_value(to, &group);
        self.sources.extend([(to, from), (from, to)]);
        self.outdate(to);
        true
    }

    /// The statements of a block, and `exit` at its end.
    fn block(&mut self, depth: usize, stmts: u64, exit: Option<Exit>) -> String {
        let base = self.scope.len();
        let mut code = Vec::new();
        for _ in 0..stmts {
            self.stmt(depth, &mut code);
        }
        if let Some(exit) = exit {
            code.push(self.leave(exit));
        }
        self.scope.truncate(base);
        code.join("\n")
    }

    fn leave(&mut self, exit: Exit) -> String {
        let mut code = String::new();
        if self.rng.percent(50)
            && let Some(eat) = self.eat(&[Kind::Vec, Kind::Struct], Some(exit))
        {
            self.seen.insert("take before an exit");
            code = format!("{eat} ");
        }
        let (exit, name) = match exit {
            Exit::Continue => ("continue;", "continue"),
            Exit::Break => ("break;", "break"),
            Exit::Return => return code + "return t;",
        };
        self.seen.insert(name);
        if let Some(innermost) = self.loops.last_mut() {
            innermost.exits.push(self.moves.clone());
        }
        code + exit
    }

    /// The body of a loop that runs up to `turns` times, with the variable `var` in it.
    fn turns(
        &mut self,
        depth: usize,
        turns: u64,
        stmts: u64,
        var: Option<&str>,
    ) -> (String, String) {
        let before = self.moves.clone();
        let base = self.scope.len();
        let outside: BTreeSet<usize> = self.scope.iter().map(|var| var.id).collect();
        let is_outside = |(a, b): &&(usize, usize)| outside.contains(a) && outside.contains(b);
        self.loops.push(Loop {
            base,
            pairs: before.shared.iter().filter(is_outside).copied().collect(),
            emptied: BTreeSet::new(),
            exits: Vec::new(),
        });
        let name = var.map(|prefix| self.declare(prefix, Kind::Num, false));
        let outer_turns = self.turns;
        self.turns *= turns;
        let body = self.block(depth + 1, stmts, None);
        self.turns = outer_turns;
        self.scope.truncate(base);
        self.moves.join(&before);
        if let Some(done) = self.loops.pop() {
            for path in &done.exits {
                self.moves.join(path);
            }
            // A value can go from one name to the next in each turn.
            for var in done.pairs.iter().map(|(a, _)| *a).collect::<BTreeSet<_>>() {
                let mut group = BTreeSet::from([var]);
                let mut to_visit = vec![var];
                while let Some(next) = to_visit.pop() {
                    to_visit.extend(others(&done.pairs, next).filter(|other| group.insert(*other)));
                }
                group.remove(&var);
                self.moves
                    .shared
                    .extend(group.into_iter().map(|other| (var, other)));
            }
        }
        (name.unwrap_or_default(), body)
    }

    fn for_range(&mut self, depth: usize, turns: u64, stmts: u64, code: &mut Vec<String>) {
        let (i, body) = self.turns(depth, turns, stmts, Some("i"));
        code.push(format!("for {i} in 0..{turns} {{\n{body}\n}}"));
    }

    fn has_time_for(&self, turns: u64, stmts: u64) -> bool {
        self.cost + self.turns * turns * stmts * 4 < MAX_COST
    }

    fn stmt(&mut self, depth: usize, code: &mut Vec<String>) {
        self.cost += self.turns;
        let tries = if self.cost < MAX_COST { 4 } else { 0 };
        let stmt = (0..tries).find_map(|_| self.any_stmt(depth));
        let stmt = stmt.unwrap_or_else(|| self.usage());
        code.push(stmt);
        if self.rng.percent(25) {
            let usage = self.usage();
            code.push(usage);
        }
    }

    /// `None` if the kind of statement that was picked is not possible here.
    fn any_stmt(&mut self, depth: usize) -> Option<String> {
        let is_in_loop = !self.loops.is_empty();
        Some(match self.rng.range(0, 24) {
            0..=2 => {
                let n = self.num();
                format!("let mut {} = mk({n});", self.declare("v", Kind::Vec, true))
            }
            3 => {
                let v = self.any(Kind::Vec)?;
                self.seen.insert("copy");
                let w = self.declare("w", Kind::Vec, false);
                format!("let {w} = {}.clone();", v.name)
            }
            4 => self.eat(&[Kind::Vec], None)?,
            5 => {
                let vars = self.assignable();
                let v = self.rng.pick(&vars)?.clone();
                if self.rng.percent(40) {
                    let from = self.any(Kind::Vec)?;
                    self.seen.insert("copy by assignment");
                    self.new_value(&v);
                    format!("{} = {}.clone();", v.name, from.name)
                } else {
                    let n = self.num();
                    self.new_value(&v);
                    format!("{} = mk({n});", v.name)
                }
            }
            6 => {
                let v = self.any(Kind::Vec)?;
                self.seen.insert("closure over a container");
                let g = self.declare("g", Kind::Closure, false);
                self.capture(v.id);
                format!("let {g} = |x| {}[x % 3] + x;", v.name)
            }
            7 => {
                let v = self.any(Kind::Vec);
                let v = v.filter(|v| v.mutable && self.allowed.closures_change_captures)?;
                if self.iterated.contains(&v.id) {
                    return None;
                }
                self.changed_by_closures.insert(v.id);
                self.seen.insert("closure that changes its capture");
                let g = self.declare("g", Kind::Closure, false);
                self.capture(v.id);
                format!(
                    "let {g} = |x| if {0}.len() < {MAX_LEN} {{ {0}.push(x); {0}.len() }} else {{ x }};",
                    v.name
                )
            }
            8 => {
                // Not `let g = f;`: the interpreter does not find `g` after `optimize_module`, which
                // removes that statement and keeps the call (an open bug).
                let f = self.any(Kind::Closure)?;
                self.call(&f);
                self.seen.insert("closure that calls a closure");
                let captured = self.captures.get(&f.id).copied();
                let g = self.declare("g", Kind::Closure, false);
                self.share(self.names, f.id);
                if let Some(captured) = captured {
                    self.captures.insert(self.names, captured);
                }
                format!("let {g} = |x| {}(x) + 1;", f.name)
            }
            9 => {
                let n = self.num();
                format!("let {} = mkh({n});", self.declare("h", Kind::Struct, false))
            }
            10 => self.eat(&[Kind::Struct], None)?,
            11 => {
                let n = self.num();
                format!("let {} = mkq({n});", self.declare("q", Kind::Enum, false))
            }
            12 if self.arenas == 0 => {
                let q = self.take(&[Kind::Enum], None)?.var;
                self.seen.insert("send");
                format!("ch.send(take {}); t += ofq(ch.recv());", q.name)
            }
            13 => {
                // A channel can keep a message for longer than an arena.
                let sent = if self.arenas == 0 {
                    format!("mkq({})", self.num())
                } else {
                    "Q.B".into()
                };
                self.seen.insert("send");
                format!(
                    "ch.send({sent}); t += match ch.recv() {{ Q.A as p => p.v[0], Q.N as p => p.n, Q.B => {} }};",
                    self.num()
                )
            }
            14 => {
                let (a, b) = (self.num(), self.num());
                format!(
                    r#"let {} = f"{{{a}}}-{{{b}}}";"#,
                    self.declare("s", Kind::Str, false)
                )
            }
            15 => {
                let n = self.num();
                format!("let {} = mks({n});", self.declare("l", Kind::Strs, false))
            }
            16 => {
                let mut texts = self.usable(Kind::Str);
                texts.extend(self.usable(Kind::Strs));
                texts.retain(|text| text.arenas == 0);
                let text = self.rng.pick(&texts)?;
                let element = if text.kind == Kind::Strs { "[0]" } else { "" };
                format!("os = {}{element};", text.name)
            }
            17 => {
                let n = self.num();
                self.names += 1;
                let b = format!("b{}", self.names);
                self.seen.insert("view of a StrBuf");
                let keep = if self.arenas == 0 {
                    format!("os = {b}.as_str();")
                } else {
                    format!("t += {b}.as_str().len();")
                };
                format!(
                    r#"let mut {b} = StrBuf.new(); {b}.push_str("ab"); {b}.push_str(f"{{{n}}}"); {keep}"#
                )
            }
            18 if is_in_loop => {
                let cond = self.cond();
                let exit = if self.rng.percent(50) {
                    Exit::Continue
                } else {
                    Exit::Break
                };
                let before = self.moves.clone();
                let leave = self.leave(exit);
                self.moves = before;
                let n = self.num();
                self.seen.insert("exit in a value");
                let x = self.declare("x", Kind::Num, false);
                format!("let {x} = if {cond} {{ {leave} 5 }} else {{ {n} }};")
            }
            19 | 20 if depth < 4 => {
                let cond = self.cond();
                let exit = match self.rng.range(0, 100) {
                    0..=29 if is_in_loop => Some(Exit::Continue),
                    30..=59 if is_in_loop => Some(Exit::Break),
                    60..=64 => Some(Exit::Return),
                    _ => None,
                };
                let before = self.moves.clone();
                let stmts = self.rng.range(1, 4);
                let then = self.block(depth + 1, stmts, exit);
                let after_then = std::mem::replace(&mut self.moves, before);
                let mut stmt = format!("if {cond} {{\n{then}\n}}");
                if self.rng.percent(30) {
                    let stmts = self.rng.range(1, 3);
                    stmt.push_str(&format!(
                        " else {{\n{}\n}}",
                        self.block(depth + 1, stmts, None)
                    ));
                }
                if exit.is_none() {
                    self.moves.join(&after_then);
                }
                stmt
            }
            21 if depth < 3 => {
                let (turns, stmts) = (self.rng.range(2, 6), self.rng.range(2, 6));
                if !self.has_time_for(turns, stmts) {
                    return None;
                }
                if self.rng.percent(60) {
                    let mut code = Vec::new();
                    self.for_range(depth, turns, stmts, &mut code);
                    return code.pop();
                }
                let i = self.declare("i", Kind::Num, true);
                let (_, body) = self.turns(depth, turns, stmts, None);
                format!("let mut {i} = 0;\nwhile {i} < {turns} {{\n{i} += 1;\n{body}\n}}")
            }
            22 if depth < 3 => {
                let v = self.any(Kind::Vec)?;
                if self.changed_by_closures.contains(&v.id) {
                    return None;
                }
                let (turns, stmts) = (3, self.rng.range(1, 4));
                if !self.has_time_for(turns, stmts) {
                    return None;
                }
                self.seen.insert("for over a container");
                // The loop is one more owner, so nothing in it moves the elements that later turns
                // read.
                self.declare("iterated", Kind::Iterated, false);
                self.share(self.names, v.id);
                self.iterated.push(v.id);
                let (e, body) = self.turns(depth, turns, stmts, Some("e"));
                self.iterated.pop();
                self.scope.pop();
                format!("for {e} in {} {{\n{body}\n}}", v.name)
            }
            23 if depth < 3 => {
                self.seen.insert("arena");
                self.arenas += 1;
                let stmts = self.rng.range(1, 4);
                let body = self.block(depth + 1, stmts, None);
                self.arenas -= 1;
                format!("arena {{\n{body}\n}}")
            }
            _ => return None,
        })
    }

    /// The newest variable is a closure that uses `var`.
    fn capture(&mut self, var: usize) {
        self.share(self.names, var);
        self.captures.insert(self.names, var);
    }
}
