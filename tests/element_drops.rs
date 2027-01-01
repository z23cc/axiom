//! A map and a channel drop what is in them once, on every engine.
use crate::engines;
use crate::support;
use engines::{ALL, refused, runs, wasm_gives};
use support::cli;

/// Values of many types that need a drop, and what is in them.
const ITEMS: &str = "module m
struct Bag { row: Vec<u64>, n: u64 }
enum Item { One, Many { row: Vec<u64> } }
fn row(n: u64) -> Vec<u64> { let mut v = Vec.new(); for i in 0..n { v.push(n); } v }
fn cell(n: u64) -> Map<u64, Vec<u64>> { let mut m = Map<u64, Vec<u64>>.new(); m.set(n, row(n)); m }
fn text(n: u64) -> StrBuf { let mut s = StrBuf.new(); s.push_u64(n); s }
fn new(n: u64) -> T { NEW }
fn size(x: T) -> u64 { SIZE }
fn noise() { let a = row(7); let b = row(9); let c = cell(5); }
fn wipe(mut m: Map<u64, T>) -> u64 { m.clear(); noise(); 1 }
fn both(x: T, n: u64) -> u64 { size(x) + n }
fn same(n: u64) -> u64 { n }
struct Net { items: Vec<T> }
trait Step { fn step(mut self) -> u64; }
impl Step for Net { fn step(mut self) -> u64 { swap(mut self.items) } }
fn swap(mut v: Vec<T>) -> u64 { v.set(0, new(2)); noise(); 1 }
fn swapped(mut v: Vec<T>) -> bool { swap(mut v) == 1 }
fn cut(mut row: Vec<u64>) -> u64 { row = [9]; noise(); 1 }
fn cleared(mut m: Map<u64, T>) -> bool { wipe(mut m) == 1 }
";

const TYPES: &[[&str; 3]] = &[
    ["Vec<u64>", "row(n)", "x.len()"],
    [
        "Map<u64, Vec<u64>>",
        "cell(n)",
        "x.get(x.keys().get(0)).len()",
    ],
    ["StrBuf", "text(n)", "Str.to_u64(x.as_str())"],
    [
        "Option<Vec<u64>>",
        "if n == 0 { None } else { Some(row(n)) }",
        "match x { None => 0, Some(v) => v.len() }",
    ],
    ["Bag", "new Bag { row: row(n), n: n }", "x.row.len()"],
    [
        "Item",
        "if n == 0 { Item.One } else { new Item.Many { row: row(n) } }",
        "match x { Item.One => 0, Item.Many as m => m.row.len() }",
    ],
];

/// Runs each of `turns` with values of the type `ty`. The sum of their results is `value`, and no
/// memory is left.
fn gives([ty, new, size]: [&str; 3], turns: &[&str], value: usize) {
    let has_task = turns[0].contains("Channel");
    let (effect, uses) = match has_task {
        true => (" uses { Task }", "Mem, Task"),
        false => ("", "Mem"),
    };
    let items = ITEMS.replace("NEW", new).replace("SIZE", size);
    let (mut fns, mut sum) = (String::new(), String::from("0"));
    for (nth, turn) in turns.iter().enumerate() {
        fns += &format!("fn turn{nth}() -> u64{effect} {{ {turn} }}\n");
        sum += &format!(" + turn{nth}()");
    }
    let source = format!("{items}{fns}fn main() -> u64 uses {{ {uses} }} {{ MAIN }}")
        .replace("<u64, T>", &format!("<u64, {ty}>"))
        .replace("<str, T>", &format!("<str, {ty}>"))
        .replace("<T>", &format!("<{ty}>"))
        .replace(": T", &format!(": {ty}"))
        .replace("-> T", &format!("-> {ty}"));
    let main = format!(
        "let before = Mem.live_allocs(); let mut s = 0; for i in 0..3 {{ s += {sum}; }}
        s * 100 + Mem.live_allocs() - before"
    );
    let value = value * 3;
    runs(
        &source.replace("MAIN", &main),
        ALL,
        &(value * 100).to_string(),
    );
    // Wasm does not count its memory, but it must not lose a value too early.
    if !has_task {
        let main = format!("{sum} + {sum} + {sum}");
        wasm_gives(&source.replace("MAIN", &main), value as u64);
    }
}

#[test]
fn a_map_and_a_channel_give_back_the_memory_of_their_values() {
    let maps = [
        "let mut m = Map<u64, T>.new(); m.set(1, new(4)); m.set(2, new(3)); size(m.get(1))",
        "let mut m = Map<str, T>.new(); m.set(\"a\", new(4)); m.set(\"b\", new(3)); size(m.get(\"a\"))",
        "let mut m = Map<u64, T>.new(); let x = new(4); m.set(1, x); m.set(1, new(4)); size(m.get(1))",
        "let mut m = Map<u64, T>.new(); m[1] = new(3); m[1] = new(4); size(m[1])",
        "let mut m = Map<u64, T>.new(); let x = new(4); if m.len() == 0 { m.set(1, x); } size(m.get(1))",
        "let mut m = Map<u64, T>.new(); m.set(1, new(4)); m.set(2, new(3));
         let s = size(m.get(1)); if m.remove(1) && !m.remove(1) { s } else { 99 }",
        "let mut m = Map<u64, T>.new(); m.set(1, new(4)); let s = size(m.get(1)); m.clear();
         if m.len() == 0 { m.set(3, new(2)); s } else { 99 }",
        "let mut s = 0; arena { let mut m = Map<u64, T>.new(); m.set(1, new(2)); m.set(1, new(4));
         s = size(m.get(1)); } s",
        // Each turn sees what the last one has changed.
        "let mut m = Map<u64, T>.new(); while m.len() < 4 { m.set(m.len(), new(4)); } m.len()",
        "let mut m = Map<u64, T>.new(); for i in 0..4 { m.set(i, new(3)); }
         let mut k = 0; while m.has(k) { m.remove(k); k += 1; } k + m.len()",
        // Each turn sees what the last one has changed.
        "let mut m = Map<u64, T>.new(); while m.len() < 4 { m.set(m.len(), new(4)); } m.len()",
        "let mut m = Map<u64, T>.new(); for i in 0..4 { m.set(i, new(3)); }
         let mut k = 0; while m.has(k) { m.remove(k); k += 1; } k + m.len()",
    ];
    let channels = [
        "let c = Channel<T>.new(); let x = new(4); c.send(take x); c.send(new(3));
         let y = c.recv(); size(y)",
        "let c = Channel<T>.new(); for k in 0..100 { c.send(new(3)); } c.len() / 25",
        "let c = Channel<T>.new(); spawn { for k in 0..9 { c.send(new(3)); } } let x = c.recv();
         Task.join_all(); c.len() / 2",
        "spawn { let c = Channel<T>.new(); c.send(new(3)); } Task.join_all(); 4",
    ];
    for ty in TYPES {
        gives(*ty, &maps, 4 * maps.len());
        gives(*ty, &channels, 4 * channels.len());
    }
}

/// Whoever has read a value has it as long as he uses it.
#[test]
fn a_value_from_a_map_stays_when_the_map_drops_it() {
    let turns = [
        "let mut m = Map<u64, T>.new(); m.set(1, new(4)); let x = m.get(1); m.set(1, new(3)); noise(); size(x)",
        "let mut m = Map<u64, T>.new(); m.set(1, new(4)); let x = m.get(1); m.remove(1); noise(); size(x)",
        "let mut m = Map<str, T>.new(); m.set(\"a\", new(4)); let x = m.get(\"a\"); m.clear(); noise(); size(x)",
        "let mut m = Map<u64, T>.new(); m.set(1, new(4)); let x = m.get(1); m = Map<u64, T>.new(); noise(); size(x)",
        "let mut m = Map<u64, T>.new(); m.set(1, new(4)); let c = m.len() == 1;
         let x = if c { m.get(1) } else { new(3) }; m.clear(); noise(); size(x)",
        "let mut m = Map<u64, T>.new(); m.set(1, new(3)); let c = m.len() == 2;
         let x = if c { m.get(1) } else { new(4) }; m.clear(); noise(); size(x)",
        "let mut m = Map<u64, T>.new(); m.set(1, new(3)); let x = m.get_or(1, new(2));
         let y = m.get_or(2, new(1)); m.clear(); noise(); size(x) + size(y)",
        "let mut m = Map<u64, T>.new(); m.set(1, new(3)); size(m.get(1)) + wipe(mut m)",
        "let mut m = Map<u64, T>.new(); m.set(1, new(3)); both(m.get(1), wipe(mut m))",
        "let mut m = Map<u64, T>.new(); m.set(1, new(4)); for i in 0..5 { let x = m.get(1);
         if i == 1 { continue; } m.clear(); noise(); if i == 2 { return size(x); } m.set(1, new(4)); } 9",
    ];
    for ty in TYPES {
        gives(*ty, &turns, 4 * turns.len());
    }
    // The checker lets no variable have a struct or an enum from `m[1]`.
    let turn = "let mut m = Map<u64, T>.new(); m[1] = new(4); let x = m[1]; m[1] = new(3); noise(); size(x)";
    gives(TYPES[0], &[turn], 4);
}

/// A later part of the statement can replace an element that an earlier part reads.
#[test]
fn a_reader_has_its_element_until_the_statement_ends() {
    let vec = "let mut v: Vec<T> = Vec.new(); v.push(new(3)); v.push(new(3)); ";
    let turns = [
        "both(v[0], swap(mut v))",
        "both(v.get(0), same(same(swap(mut v))))",
        "both(v[0], if swapped(mut v) { 1 } else { 9 })",
        "let k = v.len(); both(if k == 2 { v[0] } else { new(9) }, swap(mut v))",
        "let k = v.len(); both(if k == 3 { v[0] } else { new(3) }, swap(mut v))",
        "let f = || swap(mut v); both(v[0], f())",
        "size(v[0]) + size(v[1]) + both(v[0], swap(mut v)) - 6",
        "let mut net = new Net { items: v }; both(net.items.get(0), net.step())",
        "let mut grid: Vec<Vec<T>> = Vec.new(); grid.push(v); both(grid.get(0).get(0), swap(mut grid[0]))",
    ]
    .map(|turn| format!("{vec}{turn}"));
    let turns: Vec<_> = turns.iter().map(String::as_str).collect();
    for ty in TYPES {
        gives(*ty, &turns, 4 * turns.len());
    }
}

#[test]
fn a_row_stays_when_a_later_argument_replaces_it() {
    let turns = [
        "let mut v: Vec<Vec<u64>> = Vec.new(); v.push(row(3)); both(v[0], cut(mut v[0]))",
        "let mut v: Vec<Vec<u64>> = Vec.new(); v.push(row(3)); v[0].get(same(swap(mut v))) + 1",
        "let mut v = row(3); both(v, cut(mut v))",
    ];
    gives(TYPES[0], &turns, 4 * turns.len());
}

/// The variable that a closure or the arm of a handler captures is the one at the start of the place.
#[test]
fn a_row_stays_when_a_closure_replaces_it() {
    let rows = "let mut v: Vec<Vec<u64>> = Vec.new(); v.push(row(3));";
    let grid = "let mut v: Vec<Vec<Vec<u64>>> = Vec.new(); v.push([row(3)]); v.push([row(5)]);";
    let map = "let mut m = Map<u64, Vec<Vec<u64>>>.new(); m.set(1, [row(3)]);";
    let set =
        |place: &str| format!("if true {{ {place}.set(0, row(2)); noise(); 1 }} else {{ 0 }}");
    let cases = [
        (rows, "cut(mut v[0])".to_string(), "v[0]"),
        (grid, "swap(mut v[0])".to_string(), "v[0].get(0)"),
        (grid, set("v[0]"), "v[0].get(0)"),
        (grid, set("v.get(0)"), "v.get(0).get(0)"),
        (
            grid,
            set("(if n == 0 { v[0] } else { v[1] })"),
            "v[0].get(0)",
        ),
        (map, set("m.get(1)"), "m.get(1).get(0)"),
    ];
    let turns = cases.iter().flat_map(|(vars, change, read)| {
        [
            format!("{vars} let f = |n| {change}; both({read}, f(0))"),
            format!("{vars} let f = |n| {change}; let g = |n| f(n) + 0; both({read}, g(0))"),
        ]
    });
    let turns: Vec<_> = turns.collect();
    let turns: Vec<_> = turns.iter().map(String::as_str).collect();
    gives(TYPES[0], &turns, 4 * turns.len());
    let arms = cases.map(|(vars, change, read)| {
        format!("{vars} let n = 0; both({read}, handle ask() with Ask {{ now(k) => {change} }})")
    });
    let items = ITEMS.replace("NEW", "row(n)").replace("SIZE", "x.len()");
    let items = items.replace("module m", "").replace("<T>", "<Vec<u64>>");
    let items = items.replace("<u64, T>", "<u64, Vec<u64>>");
    let items = items
        .replace(": T", ": Vec<u64>")
        .replace("-> T", "-> Vec<u64>");
    let ask = "effect Ask { fn now(k: u64) -> u64; } fn ask() -> u64 uses { Ask } { Ask.now(1) }";
    engines::agree_all(
        &format!("{items}{ask}"),
        "",
        &arms.each_ref().map(|arm| (arm.as_str(), 4)),
    );
}

/// The guards run before the arm that reads the payload.
#[test]
fn a_payload_stays_through_the_guards_and_the_arm() {
    let vec = "let mut v: Vec<T> = Vec.new(); v.push(new(4));";
    let map = "let mut m = Map<u64, T>.new(); m.set(1, new(4));";
    let turns = [
        format!(
            "{vec} match v[0] {{ Some(p) if swapped(mut v) => p.len(), Some(p) => 9, None => 0 }}"
        ),
        format!(
            "{vec} match v.get(0) {{ Some(p) if !swapped(mut v) => 9, Some(p) => p.len(), None => 0 }}"
        ),
        format!(
            "{map} match m.get(1) {{ Some(p) if cleared(mut m) => p.len(), Some(p) => 9, None => 0 }}"
        ),
        format!("{vec} match v[0] {{ Some(p) => swap(mut v) + p.len() - 1, None => 0 }}"),
    ];
    let turns: Vec<_> = turns.iter().map(String::as_str).collect();
    gives(TYPES[3], &turns, 4 * turns.len());
}

/// A turn can replace its own element and one that comes later.
#[test]
fn a_loop_has_each_element_from_its_start() {
    let vec = "let mut v: Vec<T> = Vec.new(); v.push(new(1)); v.push(new(3)); let mut s = 0; ";
    let turns = [
        "for x in v { v.set(0, new(5)); noise(); s += size(x); } s",
        "for x in v { v.set(1, new(5)); noise(); s += size(x); } s",
        "for x in v { v[1] = new(5); noise(); s += size(x); } s",
        "for x in v { swap(mut v); s += size(x); } s",
        "for x in v { v.set(1, new(5)); s += size(x); if s == 4 { return s; } } 9",
        "for x in v { v.set(1, new(5)); s += size(x); if s == 1 { continue; } break; } s",
        "for i in 0..2 { for x in v { if i == 0 { v.set(1, new(3)); } s += size(x); } } s / 2",
    ]
    .map(|turn| format!("{vec}{turn}"));
    let turns: Vec<_> = turns.iter().map(String::as_str).collect();
    for ty in TYPES {
        gives(*ty, &turns, 4 * turns.len());
    }
    // A function can give a row of the vector another value.
    let turns = [
        "for x in v { cut(mut v[1]); s += size(x); } s",
        "for x in v { cut(mut v[1]); s += size(x); } swap(mut v); s",
        "let mut w = take v; for x in w { cut(mut w[1]); s += size(x); } s",
    ]
    .map(|turn| format!("{vec}{turn}"));
    let turns: Vec<_> = turns.iter().map(String::as_str).collect();
    gives(TYPES[0], &turns, 4 * turns.len());
}

/// A `Tensor` has its memory outside of the interpreter.
#[test]
fn a_tensor_stays_when_its_place_gets_another_one() {
    let items = "fn t(n: u64) -> Tensor { Tensor.fill(n, 1, 1.0) }
        fn both(x: Tensor, n: u64) -> u64 { x.rows() * 10 + n }
        struct Net { w: Vec<Tensor> }
        impl Net { fn step(mut self) -> u64 { self.w.set(0, t(5)); 1 } }
        fn swap(mut v: Vec<Tensor>) -> u64 { v.set(0, t(5)); 1 }";
    let cases = [
        (
            "let mut v: Vec<Tensor> = Vec.new(); v.push(t(3)); both(v[0], swap(mut v))",
            31,
        ),
        (
            "let mut n = new Net { w: [t(3)] }; both(n.w.get(0), n.step())",
            31,
        ),
        (
            "let mut v = [t(3), t(4)]; let mut s = 0; for x in v { v.set(0, t(5)); s += x.rows(); } s",
            7,
        ),
        (
            "let mut v = [t(3), t(4)]; let mut s = 0; for x in v { v.set(1, t(5)); s += x.rows(); } s",
            7,
        ),
        (
            "let mut v = [[t(3)], [t(4)]]; let mut s = 0; for x in v { v.set(1, [t(5)]); s += x[0].rows(); } s",
            7,
        ),
    ];
    runs(&engines::all_cases(items, "", &cases), ALL, "5");
}

/// `Log` has the number of each value in the order of the drops.
fn drops(body: &str, order: u64) {
    let source = format!(
        "module m
table Log {{ n: u64 }}
struct Res {{ id: u64 }}
impl Drop for Res {{ fn drop(self) uses {{ Log }} {{ Log.insert(self.id); }} }}
struct Pair {{ a: Res, b: Res }}
struct Shelf {{ m: Map<u64, Res>, k: u64 }}
fn res(n: u64) -> Res {{ new Res {{ id: n }} }}
fn turn() uses {{ Log, Task }} {{ {body} }}
fn main() -> u64 uses {{ Log, Task }} {{
    turn(); let mut order = 0; for i in 0..Log.len() {{ order = order * 10 + Log[i].n; }} order
}}"
    );
    runs(&source, ALL, &order.to_string());
}

#[test]
fn a_drop_of_the_program_runs_once_for_each_value() {
    let map = "let mut m = Map<u64, Res>.new();";
    let channel = "let c = Channel<Res>.new();";
    for (body, order) in [
        // A map drops its values in the order of insertion.
        (format!("{map} m.set(9, res(1)); m.set(3, res(2)); m.set(5, res(3));"), 123),
        (format!("{map} m.set(1, res(1)); m.set(2, res(2)); m.set(1, res(3)); Log.insert(9);"), 1932),
        (format!("{map} m.set(1, res(1)); m[1] = res(2); Log.insert(9);"), 192),
        (format!("{map} m.set(1, res(1)); m.set(2, res(2)); m.remove(1); m.remove(1); Log.insert(9);"), 192),
        (format!("{map} m.set(1, res(1)); m.set(2, res(2)); m.clear(); Log.insert(9);"), 129),
        // The map takes the value from its variable.
        (format!("{map} let r = res(1); m.set(1, r); let s = res(2); Log.insert(9);"), 921),
        (format!("{map} let r = res(1); if m.len() == 0 {{ m.set(1, r); }} Log.insert(9);"), 91),
        // The map ends with the variable that it was moved to.
        (format!("{map} m.set(1, res(1)); if m.len() == 1 {{ let n = take m; }} Log.insert(9);"), 19),
        ("let mut s = new Shelf { m: Map<u64, Res>.new(), k: 1 }; s.m.set(1, res(1)); s.m.set(1, res(2)); Log.insert(9);".into(), 192),
        ("let mut m = Map<u64, Pair>.new(); m.set(1, new Pair { a: res(1), b: res(2) }); Log.insert(9);".into(), 912),
        (format!("{channel} c.send(res(1)); c.send(res(2)); c.send(res(3)); let r = c.recv(); Log.insert(9);"), 9123),
        (format!("{channel} for i in 1..4 {{ c.send(res(i)); }} Log.insert(9);"), 9123),
        // The last of the tasks and the function that have a channel drops what is left.
        (format!("{channel} spawn {{ c.send(res(1)); }} Task.join_all(); Log.insert(9);"), 91),
    ] {
        drops(&body, order);
    }
}

#[test]
fn a_function_declares_the_effects_of_the_drops_in_a_container() {
    for (param, body) in [
        ("", "let m = Map<u64, Res>.new();"),
        ("", "let c = Channel<Res>.new();"),
        ("take m: Map<u64, Res>", ""),
        ("take m: Map<u64, Slot>", ""),
        ("take m: Map<u64, Map<u64, Res>>", ""),
        ("take s: Shelf", ""),
        ("mut m: Map<u64, Res>", "m.remove(1);"),
        ("mut m: Map<u64, Res>", "m.clear();"),
        ("mut m: Map<u64, Res>, take r: Res", "m.set(1, r);"),
        ("mut s: Shelf", "s.m.clear();"),
    ] {
        let source = |uses: &str| {
            format!(
                "module m
table Log {{ n: u64 }}
struct Res {{ id: u64 }}
impl Drop for Res {{ fn drop(self) uses {{ Log }} {{ Log.insert(self.id); }} }}
enum Slot {{ Free, Full {{ r: Res }} }}
struct Shelf {{ m: Map<u64, Res>, k: u64 }}
fn f({param}) {uses} {{ {body} }}
fn main() -> u64 {{ 1 }}"
            )
        };
        refused(&source(""), "UNDECLARED_EFFECT");
        cli(&source("uses { Log, Task }"), &["check"], 0);
    }
}
