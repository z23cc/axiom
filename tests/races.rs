//! Code that runs at the same time as other code cannot change what the other code uses.
use crate::engines;
use engines::{ALL, ENGINES, all_cases, no_check, refused, runs};
use std::time::{Duration, Instant};

const ITEMS: &str = "
table T { a: u64, b: u64 }
table Log { n: u64 }
struct Counter { n: u64 }
struct Bag { v: Vec<u64> }
struct Res { n: u64 }
impl Counter { fn inc(mut self) -> u64 { self.n += 1; self.n } fn get(self) -> u64 { self.n } }
impl Drop for Res { fn drop(self) uses { Log } { Log.insert(self.n); } }
fn fill(n: u64) uses { T } { for i in 0..n { T.insert(i, i * 2); } }
fn bump() uses { T } { T[0].a += 1; }
fn nested() uses { T } { bump(); }
fn total() -> u64 uses { T } { T.sum(a) }
fn keep(x: u64) -> u64 uses { T } { T[0].a = x; x }
fn apply(f: fn(u64) -> u64 uses { T }, x: u64) -> u64 uses { T } { f(x) }
fn by_value(x: u64) uses { T } { apply(keep, x); }
fn eat(take b: StrBuf) -> u64 { b.len() }
fn size(v: Vec<u64>) -> u64 { v.len() }
fn put(mut v: Vec<u64>, i: u64, x: u64) { v[i] = x; }
fn turns(mut v: Vec<u64>, f: fn(u64) -> u64) uses { Task } { let n = v.len(); par_for i in 0..n { v[i] = f(i); } }
fn go(f: fn(u64) -> u64, c: Channel<u64>) uses { Task } { spawn { c.send(f(1)); } }
fn pass(f: fn(u64) -> u64, c: Channel<u64>) uses { Task } { go(f, c); }
effect Ask { fn ask(x: u64) -> u64; }
effect Tell { fn tell(x: u64) -> u64; }
fn one(x: u64) -> u64 uses { Ask } { Ask.ask(x) }
fn asks(n: u64) -> u64 uses { Ask, Task } { let mut s = 0; par_for i in 0..n reduce(+: s) { s += Ask.ask(i); } s }
fn ones(n: u64) -> u64 uses { Ask, Task } { let mut s = 0; par_for i in 0..n reduce(+: s) { s += one(i); } s }
fn tells(n: u64) -> u64 uses { Tell, Task } { let mut s = 0; par_for i in 0..n reduce(+: s) { s += Tell.tell(i); } s }
fn both() uses { Ask, Task } { parallel { Ask.ask(1); Ask.ask(2); } }
fn later(c: Channel<u64>) uses { Ask, Task } { spawn { c.send(Ask.ask(1)); } }
fn through(n: u64) -> u64 uses { Ask, Task } { asks(n) }
fn of(f: fn(u64) -> u64 uses { Ask }, n: u64) -> u64 uses { Ask, Task } { let mut s = 0; par_for i in 0..n reduce(+: s) { s += f(i); } s }
fn before(n: u64) -> u64 uses { Ask, Task } { let k = Ask.ask(n); let mut s = 0; par_for i in 0..n reduce(+: s) { s += i; } s + k }
fn into(mut v: Vec<u64>) uses { Ask, Task } { let n = v.len(); par_for i in 0..n { v[i] = Ask.ask(i); } }
fn rows() uses { T, Ask, Task } { let n = T.len(); par_for i in 0..n { T[i].a = Ask.ask(i); } }
";

fn program(body: &str) -> String {
    format!("module m\n{ITEMS}fn main() -> u64 uses {{ T, Log, Task }} {{ {body} }}")
}

/// The check refuses each body with an error `code` that names what is changed.
fn all_refused(code: &str, cases: &[(&str, &str)]) {
    for (body, name) in cases {
        no_check(&program(body), code, &format!("'{name}'"));
    }
}

/// Each body gives its value on every engine but Wasm, which has no tables.
fn all_run(cases: &[(&str, u64)]) {
    let source = all_cases(ITEMS, "T, Log, Task", cases);
    runs(&source, ALL, &cases.len().to_string());
}

#[test]
fn a_turn_of_par_for_changes_only_what_is_its_own() {
    const V: &str = "let mut v: Vec<u64> = []; for i in 0..99 { v.push(0); }";
    let all = [
        // Only in some statements or expressions.
        (
            "let mut t = 0; par_for i in 0..9 { arena { t += 1; } } t",
            "t",
        ),
        (
            "let mut t = 0; par_for i in 0..9 { let u = if i > 5 { t += 1; 2 } else { 1 }; } t",
            "t",
        ),
        (
            "let mut t = 0; let w = [1, 1]; par_for i in 0..9 { for x in w { t += x; } } t",
            "t",
        ),
        (
            "let mut t = 0; par_for i in 0..9 { let u = match i { 1 => if true { t = 2; 1 } else { 0 }, _ => 0 }; } t",
            "t",
        ),
        (
            "let mut c = new Counter { n: 0 }; par_for i in 0..9 { c.inc(); } c.n",
            "c",
        ),
        (
            "let mut c = new Counter { n: 0 }; par_for i in 0..9 { c.n = i; } c.n",
            "c",
        ),
        (
            "let mut b = StrBuf.new(); par_for i in 0..9 { b.push_str(\"ab\"); } b.len()",
            "b",
        ),
        // The element of all turns, of another turn, or of a variable with the same name.
        ("V par_for i in 0..9 { v.set(0, v.get(0) + 1); } v[0]", "v"),
        ("V par_for i in 1..9 { v.set(i, v[i - 1] + 1); } v[8]", "v"),
        ("V par_for i in 1..9 { v[i] = v[i - 1] + 1; } v[8]", "v"),
        ("V par_for i in 0..9 { v[0] += 1; } v[0]", "v"),
        (
            "let mut m = Map<u64, u64>.new(); par_for i in 0..9 { m[i] = 1; } m.len()",
            "m",
        ),
        (
            "V par_for i in 0..9 { let k = i; if k < 99 { let i = k % 2; v[i] = k; } } v[0]",
            "v",
        ),
        (
            "V par_for i in 0..9 { v[i] = v.wrapping_sum(); } v[0]",
            "v",
        ),
        ("V par_for i in 0..9 { v[i] = size(v); } v[0]", "v"),
        (
            "V let g = |x| v[x + 1]; par_for i in 0..9 { v.set(i, g(i)); } v[0]",
            "v",
        ),
        ("V par_for i in 0..9 { put(mut v, i, 1); } v[0]", "v"),
        ("V par_for i in 0..9 { v.reverse(); v.sort(); } v[0]", "v"),
        // Under another name.
        (
            "V par_for i in 0..9 { let mut w = v; w.push(i); } v.len()",
            "v",
        ),
        (
            "V let mut w = v; par_for i in 0..9 { w.set(i, v[i + 1]); } v.len()",
            "v",
        ),
        (
            "let mut b = new Bag { v: [1] }; par_for i in 0..9 { b.v.push(i); } b.v.len()",
            "b",
        ),
    ];
    for (body, name) in all {
        all_refused("DATA_RACE_SHARED_MUT", &[(&body.replace('V', V), name)]);
    }
    all_refused(
        "AFFINE_USE_AFTER_MOVE",
        &[(
            "let b = StrBuf.new(); par_for i in 0..9 { eat(take b); } 0",
            "b",
        )],
    );
}

#[test]
fn a_turn_of_par_for_changes_only_its_own_row() {
    let bodies = [
        ("fill(9); par_for i in 0..9 { T[0].a += 1; } T[0].a", "T.a"),
        (
            "fill(9); par_for i in 1..9 { T[i].a = T[i - 1].a + 1; } T[8].a",
            "T.a",
        ),
        (
            "fill(9); par_for i in 0..9 { let k = i; if k < 99 { let i = k % 2; T[i].a = k; } } T[0].a",
            "T.a",
        ),
        (
            "fill(9); par_for i in 0..9 { T[i].a = T.sum(a); } T[0].a",
            "T.a",
        ),
        (
            "fill(9); par_for i in 0..9 { T[i].a = total(); } T[0].a",
            "T",
        ),
        ("par_for i in 0..9 { T.insert(i, i); } T.len()", "T"),
        // In a function, in one that this calls, in one that it has as a value, and in a `drop`.
        ("fill(9); par_for i in 0..9 { bump(); } T[0].a", "T"),
        ("fill(9); par_for i in 0..9 { nested(); } T[0].a", "T"),
        ("fill(9); par_for i in 0..9 { by_value(i); } T[0].a", "T"),
        (
            "par_for i in 0..9 { let r = new Res { n: i }; } Log.len()",
            "Log",
        ),
    ];
    all_refused("DATA_RACE_TABLE_ALIAS", &bodies);
}

#[test]
fn turns_of_par_for_that_have_nothing_in_common_run() {
    all_run(&[
        (
            "let mut v = [0, 0, 0]; let w = [4, 5, 6]; par_for i in 0..3 { v[i] = w[2 - i] + v.len(); } v[0] * 100 + v[1] * 10 + v[2]",
            987,
        ),
        (
            "let mut v = [1, 2, 3]; par_for i in 0..3 { v[i] *= v[i]; } v.wrapping_sum()",
            14,
        ),
        (
            "let mut v = [1, 2, 3]; let g = |x| x + 7; par_for i in 0..3 { v.set(i, g(v[i])); } v.wrapping_sum()",
            27,
        ),
        (
            "let mut v = [1, 2, 3]; turns(mut v, |x| x * 2); v.wrapping_sum()",
            6,
        ),
        (
            "let v = [1, 2, 3]; let mut s = 0; par_for i in 0..3 reduce(+: s) { let mut w = [v[i]]; w.push(size(v)); s += w.wrapping_sum(); } s",
            15,
        ),
        (
            "let c = new Counter { n: 4 }; let mut s = 0; par_for i in 0..3 reduce(+: s) { let mut d = new Counter { n: i }; d.inc(); s += d.n * c.get(); } s",
            24,
        ),
        (
            "fill(4); par_for i in 0..4 { T[i].a = T[i].a * 10 + T[3 - i].b; } T.sum(a)",
            72,
        ),
        (
            "let mut s = 0; let n = T.len(); par_for i in 0..n reduce(+: s) { s += total() + T.sum(b); } s",
            336,
        ),
    ]);
}

#[test]
fn branches_of_parallel_change_nothing_that_another_one_uses() {
    all_refused(
        "DATA_RACE_CONFLICT",
        &[
            (
                "let mut t = 0; parallel { arena { t += 1; } arena { t += 1; } } t",
                "t",
            ),
            (
                "let mut t = 0; let mut n = 0; parallel { t = 5; n = if t > 0 { 1 } else { 2 }; } n",
                "t",
            ),
            // Under another name.
            (
                "let mut v = [1]; let mut w = v; parallel { for i in 0..9 { v.push(1); } for i in 0..9 { w.push(2); } } v.len()",
                "w",
            ),
            (
                "let mut v = [1]; let g = |x| v[0] + x; let c = Channel<u64>.new(); parallel { v.push(1); c.send(g(1)); } c.recv()",
                "v",
            ),
            ("fill(9); parallel { bump(); bump(); } T[0].a", "T"),
            (
                "fill(9); parallel { by_value(1); by_value(2); } T[0].a",
                "T",
            ),
            (
                "fill(9); let mut n = 0; parallel { T[0].a = 5; n = total(); } n",
                "T",
            ),
            ("fill(9); parallel { T[0].a = 5; T[0].b = 6; } T[0].a", "T"),
        ],
    );
}

#[test]
fn branches_of_parallel_that_have_nothing_in_common_run() {
    all_run(&[
        (
            "let mut v = [1]; let mut w = [2]; parallel { for i in 0..9 { v.push(i); } for i in 0..9 { w.push(i); } } v.wrapping_sum() + w.len()",
            47,
        ),
        (
            "fill(3); let mut n = 0; let mut k = 0; parallel { n = total(); k = T[2].b; } n * 10 + k",
            34,
        ),
        (
            "let v = [3]; let mut a = 0; let mut b = 0; parallel { a = v[0]; b = v.len(); } a * 10 + b",
            31,
        ),
        // `g` runs in the branch that it is made for.
        (
            "let c = Channel<u64>.new(); parallel { let g = |x| x + 1; c.send(g(1)); } c.recv()",
            2,
        ),
        ("let mut a = 0; parallel { let n = 30; a = n; } a", 30),
        (
            "let mut v = [1]; let c = Channel<u64>.new(); parallel { v.push(2); c.send(v.len()) } c.recv()",
            2,
        ),
        // The change of a row is a change of `g`, so what follows waits for it.
        (
            "let mut g = [[1], [2]]; let c = Channel<u64>.new(); parallel { g[0].push(2); c.send(g[0].len()) } c.recv()",
            2,
        ),
    ]);
}

#[test]
fn a_call_cannot_change_what_a_callback_of_it_uses() {
    let body = "let mut v = [1, 2]; turns(mut v, |x| v[x + 1]); v[0]";
    refused(&program(body), "MVS_ALIASING_VIOLATION");
}

#[test]
fn a_task_changes_nothing_of_other_code() {
    all_refused(
        "DATA_RACE_SPAWN_SHARED_MUT",
        &[
            ("let mut n = 0; spawn { n = 1; } n", "n"),
            (
                "let mut n = 0; spawn { let k = if true { n += 1; 1 } else { 2 }; } n",
                "n",
            ),
            (
                "let mut c = new Counter { n: 0 }; spawn { c.n = 1; } c.n",
                "c",
            ),
            (
                "let mut c = new Counter { n: 0 }; spawn { c.inc(); } c.n",
                "c",
            ),
            ("spawn { T.insert(1, 2); } Task.join_all(); T.len()", "T"),
            (
                "fill(1); spawn { spawn { T[0].a = 3; } } Task.join_all(); T.len()",
                "T.a",
            ),
            ("fill(1); spawn { bump(); } Task.join_all(); T.len()", "T"),
            ("fill(1); spawn { nested(); } Task.join_all(); T.len()", "T"),
            (
                "fill(1); spawn { by_value(4); } Task.join_all(); T.len()",
                "T",
            ),
            (
                "spawn { let r = new Res { n: 1 }; } Task.join_all(); Log.len()",
                "Log",
            ),
        ],
    );
    let once = refused(
        &program("fill(1); spawn { bump(); } 0"),
        "DATA_RACE_SPAWN_SHARED_MUT",
    );
    assert_eq!(once.matches("✗ [").count(), 1, "{once}");
}

#[test]
fn a_function_cannot_run_a_closure_in_a_task_that_outlives_what_it_uses() {
    all_refused(
        "CONCURRENT_SHARED_OWNED_HANDLE",
        &[
            (
                "let c = Channel<u64>.new(); let v = [5, 6]; go(|x| v[x], c); c.recv()",
                "v",
            ),
            (
                "let c = Channel<u64>.new(); let v = [5, 6]; pass(|x| v[x], c); c.recv()",
                "v",
            ),
            (
                "let c = Channel<u64>.new(); let v = [5, 6]; let g = |x| v[x]; let k = |x| g(x); go(k, c); c.recv()",
                "v",
            ),
            (
                "let c = Channel<u64>.new(); let b = new Bag { v: [5, 6] }; go(|x| b.v.get(x), c); c.recv()",
                "b",
            ),
            (
                "let c = Channel<u64>.new(); let r = new Res { n: 5 }; go(|x| r.n + x, c); c.recv()",
                "r",
            ),
        ],
    );
    for (body, value) in [
        (
            "let c = Channel<u64>.new(); let k = 4; go(|x| x + k, c); c.recv()",
            "5",
        ),
        (
            "let c = Channel<u64>.new(); let d = new Counter { n: 6 }; pass(|x| d.n + x, c); c.recv()",
            "7",
        ),
        (
            "let c = Channel<u64>.new(); let v = [5, 6]; let k = v[1]; go(|x| k * 2, c); c.recv()",
            "12",
        ),
    ] {
        runs(&program(body), ENGINES, value);
    }
}

/// The arm of a handler runs where the handled code calls the operation.
#[test]
fn an_arm_that_runs_at_the_same_time_as_other_code_changes_nothing() {
    all_refused(
        "DATA_RACE_TABLE_ALIAS",
        &[
            (
                "fill(9); handle asks(9) with Ask { ask(x) => keep(x) }",
                "T",
            ),
            (
                "fill(9); handle ones(9) with Ask { ask(x) => keep(x) }",
                "T",
            ),
            (
                "fill(9); handle through(9) with Ask { ask(x) => keep(x) }",
                "T",
            ),
            (
                "fill(9); handle both() with Ask { ask(x) => keep(x) }; T[0].a",
                "T",
            ),
            (
                "fill(9); let c = Channel<u64>.new(); handle later(c) with Ask { ask(x) => keep(x) }; c.recv()",
                "T",
            ),
            (
                "fill(9); handle of(one, 9) with Ask { ask(x) => keep(x) }",
                "T",
            ),
            (
                "fill(9); handle of(|x| one(x) + 1, 9) with Ask { ask(x) => keep(x) }",
                "T",
            ),
            (
                "fill(9); let g = |x| one(x) + 1; handle of(g, 9) with Ask { ask(x) => keep(x) }",
                "T",
            ),
            // The arm of the inner handler asks.
            (
                "fill(9); handle (handle tells(9) with Tell { tell(x) => Ask.ask(x) }) with Ask { ask(x) => keep(x) }",
                "T",
            ),
            (
                "fill(9); handle (handle tells(9) with Tell { tell(x) => one(x) }) with Ask { ask(x) => keep(x) }",
                "T",
            ),
            // What the turns change.
            (
                "fill(9); handle rows() with Ask { ask(x) => total() }; T[0].a",
                "T",
            ),
        ],
    );
    all_refused(
        "DATA_RACE_SHARED_MUT",
        &[
            (
                "let mut v = [0]; handle asks(9) with Ask { ask(x) => if true { v.push(x); x } else { 0 } }",
                "v",
            ),
            (
                "let mut b = new Bag { v: [0] }; handle both() with Ask { ask(x) => if true { b.v.push(x); x } else { 0 } }; b.v.len()",
                "b",
            ),
            (
                "let mut v = [1, 2]; handle into(mut v) with Ask { ask(x) => v.len() }; v[0]",
                "v",
            ),
        ],
    );
    all_refused(
        "CONCURRENT_SHARED_OWNED_HANDLE",
        &[(
            "let v = [5, 6]; let c = Channel<u64>.new(); handle later(c) with Ask { ask(x) => v[x] }; c.recv()",
            "v",
        )],
    );
}

#[test]
fn an_arm_that_runs_after_other_code_or_only_reads_runs() {
    all_run(&[
        (
            "fill(4); handle before(3) with Ask { ask(x) => keep(x) } * 10 + T[0].a",
            63,
        ),
        (
            "let mut v = [0]; handle before(3) with Ask { ask(x) => if true { v.push(x); x } else { 0 } } * 10 + v.len()",
            62,
        ),
        ("handle asks(4) with Ask { ask(x) => x * 10 }", 60),
        (
            "let v = [5, 6, 7]; handle asks(3) with Ask { ask(x) => v[x] }",
            18,
        ),
        (
            "let n = total(); handle ones(3) with Ask { ask(x) => total() + x } - n * 3",
            3,
        ),
        // A handler in each turn.
        (
            "let mut s = 0; par_for i in 0..4 reduce(+: s) { let k = i * 2; s += handle one(i) with Ask { ask(x) => x + k }; } s",
            18,
        ),
        // The arm of the inner handler does not ask.
        (
            "fill(4); handle (handle tells(3) with Tell { tell(x) => x * 5 }) + Ask.ask(7) with Ask { ask(x) => keep(x) }",
            22,
        ),
        (
            "let k = 41; let c = Channel<u64>.new(); handle later(c) with Ask { ask(x) => x + k }; c.recv()",
            42,
        ),
    ]);
}

/// Each closure runs the one before it twice.
#[test]
fn closures_that_run_each_other_are_checked_once_in_an_arena_and_in_a_task() {
    let mut closures = String::from("let k = 1; let g0 = |x| x + k;");
    for i in 1..=40 {
        let before = i - 1;
        closures += &format!("let g{i} = |x| g{before}(x) + g{before}(0);");
    }
    for rest in [
        "arena { if k == 2 { g40(1); } } 7",
        "if k == 2 { spawn { g40(1); } } 7",
        "let c = Channel<u64>.new(); if k == 2 { go(g40, c); } 7",
    ] {
        let start = Instant::now();
        runs(&program(&format!("{closures}{rest}")), &ENGINES[..1], "7");
        let time = start.elapsed();
        assert!(time < Duration::from_secs(5), "{rest}: {time:?}");
    }
}
