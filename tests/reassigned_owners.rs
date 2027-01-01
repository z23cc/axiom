//! Each variable with a container has a share of its own, and an assignment ends the old share.
use crate::engines;
use engines::{ALL, agree, refused, runs};

const FNS: &str = "module m
struct P { v: Vec<u64>, n: u64 }
impl P { fn ten(self, k: u64) -> u64 { self.v.get(0) * 10 + k } }
fn mk(n: u64) -> Vec<u64> { [n, n + 1] }
fn mp(n: u64) -> P { new P { v: mk(n), n: n } }
fn renew(mut v: Vec<u64>, n: u64) -> u64 { v = mk(n); 1 }
fn renew_buf(mut b: StrBuf) -> u64 { b = StrBuf.new(); b.push_str(\"x\"); 1 }
fn more(take v: Vec<u64>) -> Vec<u64> { let mut w = take v; w.push(9); w }
fn len(take v: Vec<u64>) -> u64 { v.len() }
fn ten(v: Vec<u64>, k: u64) -> u64 { v[0] * 10 + k }
fn call(g: fn(u64) -> u64, x: u64) -> u64 { g(x) }
fn check(n: u64) -> Result<u64, u64> { if n > 8 { Err(n) } else { Ok(n) } }
fn or_error(r: Result<u64, u64>) -> u64 { match r { Ok(x) => x, Err(e) => e } }
";

type Row = (&'static str, u64);

/// The items of a program with the function `work`, and the value of `work`.
const JUMPS: &[Row] = &[
    (
        "fn work() -> u64 { let mut a = mk(1); let mut b = mk(2);
        for i in 0..3 { let t = take a; a = take b; b = take t; } a[0] * 10 + b[0] }",
        21,
    ),
    (
        "fn work() -> u64 { let mut v = mk(0); let mut t: u64 = 0;
        for i in 0..6 { if i == 2 { continue; } v = mk(i); if i == 4 { break; } t = t * 10 + v[0]; }
        t * 10 + v[0] }",
        134,
    ),
    (
        "fn work() -> u64 { let mut v = mk(1); let mut t: u64 = 0;
        for i in 0..3 { let was = take v; v = mk(i + 2); if i == 1 { continue; } t = t * 10 + was[0]; }
        t * 10 + v[0] }",
        134,
    ),
    (
        "fn f(c: u64) -> u64 { let mut v = mk(1); let mut i: u64 = 0;
        while i < 5 { i = i + 1; if i == c { return v[0] * 10 + i; } v = mk(i + 2); } v[0] }
      fn work() -> u64 { f(1) * 1000 + f(4) * 10 + f(9) }",
        11547,
    ),
    (
        "fn f(c: u64) -> Result<u64, u64> { let mut v = mk(1); let w = take v; v = mk(5);
        let k = check(c)?; v = mk(k); Ok(v[0] * 10 + w[0]) }
      fn work() -> u64 { or_error(f(8)) * 10 + or_error(f(9)) }",
        819,
    ),
    (
        "fn f(c: bool) -> u64 { let mut v = mk(1); let mut w = mk(3);
        if c { w = take v; } else { w = mk(4); } v = mk(8); w[0] * 10 + v[0] }
      fn work() -> u64 { f(true) * 100 + f(false) }",
        1848,
    ),
    (
        "fn work() -> u64 { let mut v = mk(1); let mut t: u64 = 0;
        for i in 0..3 { v = if i == 1 { v } else { mk(i + 3) }; t = t * 10 + v[0]; } t }",
        335,
    ),
    (
        "fn work() -> u64 { let mut v = mk(1); let mut t: u64 = 0;
        for x in v { if x == 1 { v = mk(5); continue; } t = t + x + v[0]; break; } t }",
        7,
    ),
];

const MOVES: &[Row] = &[
    (
        "fn work() -> u64 { let mut v = mk(1); let mut t: u64 = 0;
        for i in 0..4 { v = more(take v); if i == 1 { v = mk(7); continue; } t = t * 10 + v.len(); }
        t * 10 + v[0] }",
        3347,
    ),
    (
        "fn f(c: bool) -> u64 { let mut v = mk(1); if c { let k = len(take v); return k; }
        v = mk(6); let w = take v; v = mk(7); v[0] * 10 + w[0] }
      fn work() -> u64 { f(true) * 100 + f(false) }",
        276,
    ),
    (
        "fn f(take v: Vec<u64>, c: bool) -> Vec<u64> { if c { v = more(take v); } v }
      fn work() -> u64 { let a = f(take mk(1), true); let b = f(take mk(1), false);
        a.len() * 10 + b.len() }",
        32,
    ),
];

const PARAMETERS: &[Row] = &[
    (
        "fn f(mut v: Vec<u64>) -> u64 { let mut w = v.clone(); w = mk(7); w[0] * 10 + v[0] }
      fn work() -> u64 { let mut v = mk(1); f(mut v) * 10 + v[0] }",
        711,
    ),
    (
        "fn f(mut v: Vec<u64>, c: bool) -> u64 { let was = v.clone();
        if c { v = mk(6); return was[0]; } v = take was; v[0] }
      fn work() -> u64 { let mut v = mk(2); let a = f(mut v, true); let b = f(mut v, false);
        a * 100 + b * 10 + v[0] }",
        266,
    ),
    (
        "fn f(mut v: Vec<u64>, n: u64) -> Result<u64, u64> {
        v = mk(n); let k = check(n)?; v = mk(k + 1); Ok(k) }
      fn work() -> u64 { let mut v = mk(1); let w = v.clone(); let a = or_error(f(mut v, 9)); let k = v[0];
        let b = or_error(f(mut v, 3)); a * 1000 + k * 100 + v[0] * 10 + w[0] }",
        9941,
    ),
    (
        "fn f(mut a: Vec<u64>, mut b: Vec<u64>) { let t = a.clone(); a = b.clone(); b = take t; }
      fn work() -> u64 { let mut x = mk(1); let mut y = mk(4); f(mut x, mut y);
        x[0] * 10 + y[0] }",
        41,
    ),
    (
        "fn f(mut v: Vec<u64>, n: u64) { if n == 0 { return; } v = mk(n); f(mut v, n - 1); }
      fn work() -> u64 { let mut v = mk(9); let w = v.clone(); f(mut v, 4); v[0] * 10 + w[0] }",
        19,
    ),
    (
        "fn work() -> u64 { let mut p = mp(1); let mut q = mp(2);
        for i in 0..3 { renew(mut p.v, i + 4); if i == 1 { continue; } renew(mut q.v, p.v.get(0)); }
        p.v.get(0) * 10 + q.v.get(0) }",
        66,
    ),
];

const OPERANDS: &[Row] = &[
    (
        "fn work() -> u64 { let mut v = mk(3); ten(v, renew(mut v, 5)) * 100 + v[0] }",
        3105,
    ),
    (
        "fn work() -> u64 { let mut v = mk(3); ten(v, ten(v, renew(mut v, 5))) * 10 + v[0] }",
        615,
    ),
    (
        "fn work() -> u64 { let mut p = mp(3); p.ten(renew(mut p.v, 5)) * 100 + p.v.get(0) }",
        3105,
    ),
    (
        "fn work() -> u64 { let mut v = mk(3); let w = v.clone(); v.push(renew(mut v, 5));
        w.len() * 100 + v.len() * 10 + v[0] }",
        235,
    ),
    (
        "fn work() -> u64 { let mut p = mp(3); p.v.push(renew(mut p.v, 5));
        p.v.len() * 10 + p.v.get(0) }",
        35,
    ),
];

const CLOSURES: &[Row] = &[
    (
        "fn work() -> u64 { let mut v = mk(1); let g = |x| v[0] + x; let a = call(g, 1); v = mk(5);
        a * 100 + call(g, 1) * 10 + v[0] }",
        225,
    ),
    (
        "fn work() -> u64 { let mut v = mk(1); let mut t: u64 = 0;
        for i in 0..3 { let g = |x| v[0] + x; v = mk(i * 2); t = t * 10 + g(0); }
        t * 10 + v[0] }",
        1024,
    ),
    (
        "fn work() -> u64 { let mut p = mp(1); let g = |x| p.v.get(0) + x; renew(mut p.v, 5);
        g(1) * 10 + p.v.get(0) }",
        25,
    ),
];

const KINDS: &[Row] = &[
    (
        "fn work() -> u64 { let mut a = mk(1); let mut b = a.clone(); a.push(5); b.push(6);
        let k = a.len() * 10 + b.len(); a = b.clone(); a.push(1); k * 100 + a.len() * 10 + b.len() }",
        3343,
    ),
    (
        "fn work() -> u64 { let mut v = mk(1); let mut t: u64 = 0;
        arena { let w = v.clone(); let mut u = mk(4); u = mk(5); t = u[0] * 10 + w[0]; }
        v = mk(t); v[0] }",
        51,
    ),
    (
        "fn work() -> u64 { let mut m: Map<u64, u64> = Map.new(); m.set(1, 5); let was = m.clone();
        for i in 0..3 { m = Map.new(); m.set(1, was.get(1) + i); if i == 1 { break; } }
        was.get(1) * 10 + m.get(1) }",
        56,
    ),
    (
        "fn work() -> u64 { let mut b = StrBuf.new(); b.push_str(\"abc\"); let was = b.clone();
        renew_buf(mut b); was.len() * 10 + b.len() }",
        31,
    ),
    (
        "fn work() -> u64 { let mut t: Tensor = Tensor.zeros(2, 2); t.set(0, 0, 3.0); let u = t;
        for i in 0..3 { t = Tensor.zeros(2, 2); }
        if u.get(0, 0) > t.get(0, 0) { 1 } else { 2 } }",
        1,
    ),
    (
        "fn work() -> u64 uses { Task } { let mut c: Channel<u64> = Channel.new(4);
        for i in 0..3 { let d = c; c = Channel.new(4); d.send(i); c.send(d.recv() + 1); }
        c.recv() }",
        3,
    ),
];

const TABLES: &[&[Row]] = &[JUMPS, MOVES, PARAMETERS, OPERANDS, CLOSURES, KINDS];

#[test]
fn an_assignment_changes_only_the_variable_that_it_names() {
    for (items, value) in TABLES.concat() {
        let source = format!("{FNS}{items}\nfn main() -> u64 uses {{ Task }} {{ work() }}");
        // Wasm has no tensors and no channels.
        if items.contains("Tensor") || items.contains("Channel") {
            runs(&source, ALL, &value.to_string());
        } else {
            agree(&source, value);
        }
    }
}

#[test]
fn no_old_container_stays_after_the_function() {
    for (items, _) in TABLES.concat() {
        let main = "fn main() -> u64 uses { Mem, Task } {
    let mut sum = work(); let before = Mem.live_allocs();
    for turn in 0..50 { sum = sum + work(); }
    Mem.live_allocs() - before
}";
        runs(&format!("{FNS}{items}\n{main}"), ALL, "0");
    }
}

/// `main` makes other containers before it reads the map, so a value that was freed is lost.
#[test]
fn a_map_has_a_share_of_each_container_in_it() {
    for (fill, value) in [
        ("m.set(0, v); m.set(1, mk(6));", 56),
        ("m[0] = v; m[1] = mk(6);", 56),
        (
            "let mut row = mk(1); for i in 0..2 { m.set(i, row); row = mk(i + 5); }",
            15,
        ),
        (
            "let mut row = mk(1); m.set(0, row); row = mk(7); m.set(1, row); row = mk(8);",
            17,
        ),
        ("let same = take v; m.set(0, same); m.set(1, mk(3));", 53),
        (
            "let w = mk(8); m.set(0, if w.len() > 9 { w } else { v }); m.set(1, mk(8));",
            58,
        ),
        ("m.set(0, v); m.set(1, mk(5)); m.set(0, mk(4));", 45),
    ] {
        let fill = format!("fn fill(mut m: Map<u64, Vec<u64>>, take v: Vec<u64>) {{ {fill} }}");
        let main = "fn main() -> u64 {
    let mut m = Map<u64, Vec<u64>>.new(); fill(mut m, take mk(5));
    let mut other: u64 = 0; for i in 0..50 { let mut w = mk(77); w.push(i); other += w.len(); }
    let a = m.get(0); let b = m.get(1); a[0] * 10 + b[0] + other - 150
}";
        agree(&format!("{FNS}{fill}\n{main}"), value);
    }
}

/// A struct has one owner.
#[test]
fn a_map_cannot_store_a_borrowed_struct() {
    for store in ["m.set(1, p);", "m[1] = p;"] {
        let program = |mode: &str| {
            format!(
                "{FNS}fn fill(mut m: Map<u64, P>, {mode} p: P) {{ {store} }}
                 fn main() -> u64 {{
                     let mut m = Map<u64, P>.new(); fill(mut m, {mode} mp(5));
                     let mut other: u64 = 0; for i in 0..50 {{ other += len(take mk(i)); }}
                     let p = m.get(1); ten(p.v, 1) + other - 100
                 }}"
            )
        };
        refused(&program(""), "MVS_MOVE_FROM_BORROW");
        agree(&program("take"), 51);
    }
}
