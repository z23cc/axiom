//! A container has one owner. When it is moved, no other name for it can be used.
use crate::engines;
use crate::support;
use engines::{ALL, ENGINES, agree_all, all_cases, no_check, refused, runs};
use std::time::{Duration, Instant};

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

const HEAD: &str = r#"module m
struct H { v: Vec<u64> }
enum Q { A { v: Vec<u64> }, B }
fn mk(n: u64) -> Vec<u64> { [n, n + 1] }
fn mkq(n: u64) -> Q { new Q.A { v: mk(n) } }
fn eat(take v: Vec<u64>) -> u64 { v.len() }
fn eatq(take q: Q) -> u64 { 1 }
"#;

fn program(code: &str) -> String {
    let effects = if code.contains("Mem.") {
        " uses { Mem }"
    } else if code.contains("Channel") || code.contains("par_for") {
        " uses { Task }"
    } else {
        ""
    };
    format!("{HEAD}fn main() -> u64{effects} {{ {code} }}")
}

/// `j` takes the memory of what was freed before it.
fn gives(cases: &[(&str, &str)]) {
    for (code, value) in cases {
        let source = program(&code.replace("END", "let j = [77, 88];"));
        runs(&source, ENGINES, value);
        runs(&source, &[LLVM], value);
    }
}

fn moved(cases: &[&str]) {
    for code in cases {
        refused(&program(code), "AFFINE_USE_AFTER_MOVE");
    }
}

#[test]
fn another_name_for_a_moved_container_cannot_be_used() {
    moved(&[
        "let v = mk(1); let w = v; eat(take v); w[0]",
        "let v = mk(1); let w = v; eat(take w); v[0]",
        "let v = mk(1); let w = v; let x = v; eat(take w); x[0]",
        "let v = mk(1); let w = v; let x = w; eat(take v); x[0]",
        "let v = mk(1); let mut w = mk(5); w = v; eat(take v); w[0]",
        "let v = mk(1); let w = v; let h = new H { v: v }; w[0]",
        "let v = mk(1); let w = v; if w[0] == 1 { eat(take v); } w[0]",
        "let v = mk(1); let mut w = mk(5); if v[0] == 1 { w = v; } eat(take v); w[0]",
        "let v = mk(1); let mut w = mk(5); if v[0] == 1 { w = v; } else { w = mk(3); } eat(take w); v[0]",
        "let v = mk(1); let w = v; let g = |x| w[0] + x; eat(take v); g(1)",
        "let v = mk(1); let g = |x| v[0] + x; let k = g; eat(take v); k(1)",
        // The closure changes only its own copy of `v`.
        "let mut v = mk(1); let w = v; let g = |x| if x > 5 { v = [x]; x } else { 0 }; g(1); eat(take w); v[0]",
        "let q = mkq(1); match q { Q.A as p => if 1 == 1 { eatq(take q); p.v.len() } else { 0 }, Q.B => 9 }",
    ]);
}

#[test]
fn a_loop_does_not_move_a_container_that_the_next_turn_uses() {
    moved(&[
        "let v = mk(1); for i in 0..2 { let w = v; eat(take w); } 1",
        "let v = mk(1); for i in 0..3 { if i == 1 { eat(take v); continue; } } 1",
        "let v = mk(1); for i in 0..3 { if i == 1 { eat(take v); break; } } v[0]",
        "let v = mk(1); for i in 0..3 { if i < 2 { eat(take v); continue; } return 5; } 1",
        "let v = mk(1); for k in 0..2 { for i in 0..3 { if i == 1 { eat(take v); break; } } } 1",
        "let v = mk(1); while eat(take v) > 5 { return 1; } v[0]",
        "let mut w = mk(5); for i in 0..3 { let v = mk(i); w = v; eat(take v); } w[0]",
        "let mut w = mk(5); for i in 0..3 { w[0]; let v = mk(i); w = v; eat(take v); } 1",
        "let mut w = mk(5); while w.len() > 0 { let t = mk(1); w = t; eat(take t); } 1",
        "let v = mk(1); par_for i in 0..4 { eat(take v); } 1",
        "let v = mk(1); par_for i in 0..4 { let w = v; eat(take w); } 1",
        // The second turn has the first `a` in `b`.
        "let mut a = mk(1); let mut b = mk(2); let mut s = 0; for i in 0..3 { let t = a; a = mk(i); eat(take t); s = s * 100 + b[0]; b = a; } s",
        "let mut a = mk(1); let mut b = mk(2); let mut c = mk(3); let mut s = 0; for i in 0..4 { let t = a; a = mk(i); eat(take t); s = s * 100 + c[0]; c = b; b = a; } s",
        "let mut u = mk(6); let mut w = mk(9); let mut n = 0; for i in 0..4 { let o = u; let v = mk(i); u = v; eat(take o); n = n * 100 + w[0]; if i == 1 { w = v; } } n",
        // The second turn has `b` in `t`.
        "let b = mk(2); let mut w = mk(1); for i in 0..2 { let t = w; w = b; eat(take t); } b[0]",
        "let c = mk(3); let mut x = mk(1); let mut y = mk(2); for i in 0..3 { eat(take x); x = y; y = c; } c[0]",
        "let c = mk(3); let mut x = mk(1); let mut i = 0; while i < 3 { i += 1; let t = x; if i == 1 { x = c; continue; } eat(take t); x = mk(i); } c[0]",
    ]);
}

#[test]
fn a_name_with_a_new_value_does_not_share_the_old_one() {
    gives(&[
        (
            "let v = mk(1); let w = take v; let n = eat(take w); END n + j[0]",
            "79",
        ),
        (
            "let mut v = mk(1); let w = take v; v = mk(8); let n = eat(take v); END w[0] + j[0]",
            "78",
        ),
        (
            "let mut v = mk(1); let w = take v; v = mk(8); let n = eat(take w); END v[0] + j[0]",
            "85",
        ),
        (
            "let v = mk(1); let mut w = mk(5); w = v.clone(); w = mk(9); let n = eat(take v); END w[0] + j[0]",
            "86",
        ),
        (
            "let mut a = mk(1); let mut b = mk(5); let t = take a; a = take b; b = take t; let n = eat(take a); END b[0] + j[0]",
            "78",
        ),
        (
            "let mut a = mk(1); let mut b = mk(5); for i in 0..3 { let t = take a; a = take b; b = take t; } END a[0] * 100 + b[0]",
            "501",
        ),
        (
            "let mut w = mk(5); for i in 0..3 { let v = mk(i); let o = take w; w = take v; eat(take o); } END w[0] + j[0]",
            "79",
        ),
        (
            "let v = mk(1); if v[0] == 9 { let w = take v; return eat(take w); } END v[0] + j[0]",
            "78",
        ),
        (
            "let v = mk(1); let t = match v[0] { 9 => if v[0] == 9 { return eat(take v); } else { 1 }, _ => 6 }; END t + v[1] + j[0]",
            "85",
        ),
    ]);
}

#[test]
fn swapped_containers_do_not_share() {
    gives(&[
        (
            "let mut a = mk(5); let mut b = mk(1); if a[0] > b[0] { let t = take a; a = take b; b = take t; } let n = eat(take a); END b[0] * 100 + j[0]",
            "577",
        ),
        (
            "let mut a = mk(1); let mut b = mk(5); for i in 0..3 { let t = take a; a = take b; b = take t; } let n = eat(take a); END b[0] * 100 + j[0]",
            "177",
        ),
        (
            "let mut a = mk(1); let mut b = mk(2); let mut i = 0; while i < 6 { i += 1; let c = mk(a[0] + b[0]); let o = take a; a = take b; b = take c; eat(take o); } END b[0] * 100 + j[0]",
            "3477",
        ),
    ]);
}

#[test]
fn a_new_value_replaces_one_that_was_moved() {
    gives(&[
        (
            "let mut a = mk(1); let t = take a; eat(take t); a = mk(9); END a[0] * 100 + j[0]",
            "977",
        ),
        (
            "let mut a = mk(1); eat(take a); a = mk(9); END a[0] * 100 + j[0]",
            "977",
        ),
        (
            "let mut a = mk(1); let mut n = 0; for i in 0..4 { if i % 2 == 0 { n += eat(take a); a = mk(i); } } END n * 1000 + a[0] * 100 + j[0]",
            "4277",
        ),
        (
            "let mut buf = mk(0); let c = Channel<Vec<u64>>.new(4); for i in 0..3 { buf.push(i); let full = take buf; c.send(take full); buf = Vec.new(); } END let r = c.recv(); r.len() * 1000 + buf.len() * 100 + j[0]",
            "3077",
        ),
        (
            "let mut n = 0; let mut w = mk(9); for i in 0..4 { let v = mk(i); w = v.clone(); if i % 2 == 0 { n += eat(take v); END continue; } n = n * 100 + w[0]; } n",
            "20303",
        ),
        (
            "let mut w = mk(5); for i in 0..3 { let v = mk(i); w = v.clone(); eat(take v); } END j[0]",
            "77",
        ),
        (
            "let mut w = mk(5); while w.len() > 0 { let t = mk(1); w = t.clone(); eat(take t); break; } END j[0]",
            "77",
        ),
        (
            "let mut s = 0; par_for i in 0..9 reduce(+: s) { let v = mk(i); s = s + eat(take v); } s",
            "18",
        ),
    ]);
}

#[test]
fn a_move_before_continue_or_break_is_only_on_that_path() {
    gives(&[
        (
            "let mut t = 0; for i in 0..4 { let v = mk(i); if i == 1 { t += eat(take v); continue; } if i == 3 { t += eat(take v); break; } t += v[1]; } END t * 100 + j[0]",
            "877",
        ),
        (
            "let mut t = 0; for i in 0..4 { let v = mk(i); let w = v.clone(); if i % 2 == 0 { t += eat(take w); continue; } t += v[1] + w[0]; } END t * 100 + j[0]",
            "1477",
        ),
        (
            "let mut t = 0; let mut i = 0; while i < 4 { i += 1; let v = mk(i); if i == 2 { t += eat(take v); continue; } else { t += v[0]; } t += v[1]; } END t * 100 + j[0]",
            "2177",
        ),
        (
            "let mut t = 0; for i in 0..3 { let v = mk(i); let g = |x| v[0] + x; if i == 1 { t += eat(take v); continue; } t += g(1); } END t * 100 + j[0]",
            "677",
        ),
        (
            "let mut t = 0; for i in 0..3 { let v = mk(i); for k in 0..3 { if k == 1 { continue; } t += v[0]; } t += eat(take v); } END t * 100 + j[0]",
            "1277",
        ),
        // After the `break` there is no next turn.
        (
            "let v = mk(1); let mut t = 0; for i in 0..5 { if i == 3 { t += eat(take v); break; } t += v[1]; } END t * 100 + j[0]",
            "877",
        ),
        (
            "let v = mk(1); let mut t = 0; for i in 0..3 { if i == 9 { t += eat(take v); break; } t += v[1]; } END t * 100 + j[0]",
            "677",
        ),
        (
            "let before = Mem.live_allocs(); let mut t = 0; for k in 0..9 { let v = mk(k); let mut i = 0; while true { i += 1; if i == 2 { t += eat(take v); break; } t += v[0]; } } t * 100 + Mem.live_allocs() - before",
            "5400",
        ),
    ]);
}

#[test]
fn a_closure_can_have_a_closure_with_the_name_of_an_outer_one() {
    gives(&[(
        "let v = mk(1); let k = |x| v[0] + x; let g = |x| if x > 0 { let k = |y| y + 1; k(x) } else { 0 }; let n = eat(take v); END g(1) + n",
        "4",
    )]);
    moved(&[
        "let v = mk(1); let k = |x| v[0] + x; let g = |x| if x > 0 { let n = k(x); let k = |y| y + 1; k(n) } else { 0 }; eat(take v); g(1)",
    ]);
}

#[test]
fn many_closures_do_not_slow_down_the_interpreter() {
    let mut code = String::from("let g0 = |x| x + 1;");
    for i in 1..=24 {
        code.push_str(&format!(" let g{i} = |x| g{}(x) + 1;", i - 1));
    }
    code.push_str(" g24(1)");
    let start = Instant::now();
    runs(&program(&code), &[&["run"]], "26");
    let time = start.elapsed();
    assert!(time < Duration::from_secs(5), "{time:?}");
}

/// A `Vec` and a struct that owns one, with every place that moves a value of the type.
#[test]
fn a_value_with_an_owner_is_moved_from_no_place() {
    let places = [
        ("", "eat(take SRC)"),
        ("return SRC;", "out().first()"),
        ("SRC", "out().first()"),
        ("", "let h = new H { f: SRC }; h.f.first()"),
        (
            "",
            "match new E.A { f: SRC } { E.A as x => x.f.first(), E.B => 0 }",
        ),
        (
            "",
            "let c = Channel<T>.new(4); c.send(take SRC); let r = c.recv(); r.first()",
        ),
        ("", "let w = SRC; eat(take w)"),
        ("", "(SRC).done()"),
        ("", "let w = SRC; w.done()"),
    ];
    let owned = [
        "m[1]",
        "m.get(1)",
        "p.f",
        "if n == 1 { m[1] } else { mk(5) }",
        "if n == 2 { mk(5) } else { m[1] }",
        "if n == 1 { m.get(1) } else { mk(5) }",
        "if n == 2 { mk(5) } else { m.get(1) }",
        "if n == 1 { p.f } else { mk(5) }",
        "if n == 2 { mk(5) } else { p.f }",
    ];
    let fresh = ["mk(1)", "if n == 1 { mk(1) } else { mk(5) }"];

    for (ty, new) in [("Vec<u64>", "[n, n + 1]"), ("V", "new V { v: [n, n + 1] }")] {
        for (out, code) in places {
            // Only a struct has methods of its own.
            if ty == "Vec<u64>" && code.contains("done()") {
                continue;
            }
            let program = |src: &str| {
                let setup = "let mut m = Map<u64, T>.new(); m.set(1, mk(1));
                    let p = new H { f: mk(1) }; let n = m.len();";
                let out = match out {
                    "" => String::new(),
                    code => format!("fn out() -> T {{ {setup} {code} }}"),
                };
                let first = if ty == "Vec<u64>" {
                    "get(0)"
                } else {
                    "v.get(0)"
                };
                format!(
                    "module m
                     struct V {{ v: Vec<u64> }}
                     struct H {{ f: T }}
                     enum E {{ A {{ f: T }}, B }}
                     impl V {{ fn done(take self) -> u64 {{ self.v.get(0) }} }}
                     fn mk(n: u64) -> T {{ {new} }}
                     fn eat(take x: T) -> u64 {{ x.first() }}
                     {out}
                     fn main() -> u64 uses {{ Task }} {{ {setup} {code} }}"
                )
                .replace("out().first()", "let r = out(); r.first()")
                .replace("first()", first)
                .replace("SRC", src)
                .replace("<T>", &format!("<{ty}>"))
                .replace(", T>", &format!(", {ty}>"))
                .replace(": T", &format!(": {ty}"))
                .replace("-> T", &format!("-> {ty}"))
            };
            for src in owned {
                let source = program(src);
                let (report, _) = support::cli(&source, &["check"], 2);
                let codes = [
                    "MVS_MOVE_FROM_BORROW",
                    "MVS_BORROW_ESCAPE_RETURN",
                    "DROP_ALIAS",
                ];
                assert!(
                    codes.iter().any(|c| report.contains(c)),
                    "{source}\n{report}"
                );
            }
            for src in fresh {
                runs(&program(src), ALL, "1");
            }
        }
    }
}

/// Owners and the functions that take them.
const OWNERS: &str = r#"
struct H { v: Vec<u64> }
enum Q { A { v: Vec<u64> }, B }
struct W { q: Q }
effect E { fn op(v: Vec<u64>) -> u64; fn two(w: Vec<u64>, v: Vec<u64>) -> u64; }
impl H {
    fn plus(self, n: u64) -> u64 { self.v.get(0) + n }
    fn join(self, take h: H) -> u64 { self.v.get(0) + eath(take h) }
    fn end(take self) -> u64 { self.v.len() }
}
fn mk(n: u64) -> Vec<u64> { [n, n + 1] }
fn mkq(n: u64) -> Q { new Q.A { v: mk(n) } }
fn eat(take v: Vec<u64>) -> u64 { v.len() }
fn eatq(take q: Q) -> u64 { match q { Q.A as p => p.v.len(), Q.B => 0 } }
fn eath(take h: H) -> u64 { h.v.len() }
fn both(w: Vec<u64>, take v: Vec<u64>) -> u64 { let n = eat(take v); n + w[0] }
fn field(w: Vec<u64>, take h: H) -> u64 { let n = eath(take h); n + w[0] }
"#;

fn not_owned(code: &str, words: &str, bodies: &[&str]) {
    for body in bodies {
        let uses = "Net, Task";
        let source = format!("module m{OWNERS}fn main() -> u64 uses {{ {uses} }} {{ {body} }}");
        no_check(&source, code, words);
    }
}

#[test]
fn a_call_does_not_move_what_it_also_reads() {
    not_owned(
        "MVS_ALIASING_VIOLATION",
        "a later part of the same call moves it",
        &[
            "let v = mk(40); both(v, take v)",
            "let h = new H { v: mk(40) }; field(h.v, take h)",
            "let v = mk(40); let w = v; both(w, take v)",
            "let v = mk(40); both(v, take mk(eat(take v)))",
            "let h = new H { v: mk(40) }; h.join(take h)",
            "let h = new H { v: mk(40) }; h.plus(eath(take h))",
            "let mut v = mk(40); v.push(eat(take v)); 1",
            "let v = mk(40); v.get(eat(take v))",
            "let v = mk(40); handle E.two(v, take v) with E { op(v) => 1, two(w, v) => w[0] }",
        ],
    );
}

#[test]
fn a_field_has_no_second_owner() {
    not_owned(
        "MVS_MOVE_FROM_BORROW",
        "cannot move borrowed value 'o'",
        &[
            "let h = new H { v: mk(1) }; let mut o = mk(5); o = h.v; eat(take o)",
            "let h = new H { v: mk(1) }; let mut o = mk(5); if o[0] == 5 { o = h.v; } eat(take o)",
        ],
    );
    not_owned(
        "MVS_MOVE_FROM_BORROW",
        "a container owns its elements",
        &[
            "let h = new H { v: mk(1) }; let mut a = Vec<Vec<u64>>.new(); a.push(h.v); a.len()",
            "let h = new H { v: mk(1) }; let mut m = Map<u64, Vec<u64>>.new(); m.set(1, h.v); m.len()",
            "let h = new H { v: mk(1) }; let a = [h.v]; a.len()",
        ],
    );
}

#[test]
fn a_matched_variant_only_borrows_the_value() {
    not_owned(
        "MVS_MOVE_FROM_BORROW",
        "cannot move borrowed value 'd'",
        &[
            "let q = mkq(1); match q { Q.A as d => eatq(take d), Q.B => 9 }",
            "match mkq(1) { Q.A as d => eatq(take d), Q.B => 9 }",
            "let q = mkq(1); match q { Q.A as d => if 1 == 1 { let w = new W { q: d }; 1 } else { 0 }, Q.B => 9 }",
            "let c = Channel<Q>.new(2); let q = mkq(1); match q { Q.A as d => if 1 == 1 { c.send(take d); 1 } else { 0 }, Q.B => 9 }",
        ],
    );
    not_owned(
        "MVS_BORROW_ESCAPE_RETURN",
        "cannot return borrowed value 'd'",
        &["let q = mkq(1); let r = match q { Q.A as d => d, Q.B => mkq(5) }; eatq(take r)"],
    );
    let param = "fn f(q: Q) -> u64 { match q { Q.A as d => eatq(take d), Q.B => 9 } }";
    let source = format!("module m{OWNERS}{param}\nfn main() -> u64 {{ f(mkq(1)) }}");
    no_check(
        &source,
        "MVS_MOVE_FROM_BORROW",
        "cannot move borrowed value 'd'",
    );
}

#[test]
fn a_move_in_another_tier_or_an_unknown_function_counts() {
    not_owned(
        "AFFINE_USE_AFTER_MOVE",
        "'v'",
        &[
            "let v = mk(1); let n = @server { eat(take v) }; n + v[0]",
            "let v = mk(1); let n = @server { eat(take v) }; n + eat(take v)",
            "let v = mk(1); let n = @server { if v[0] == 1 { eat(take v) } else { 0 } }; n + v[0]",
            "let v = mk(1); handle E.op(take v) + v[0] with E { op(v) => 1, two(w, v) => 1 }",
        ],
    );
    let apply =
        "fn ap(g: fn(Vec<u64>) -> u64) -> u64 { let v = mk(1); let n = g(take v); n + v[0] }";
    let source = format!("module m{OWNERS}{apply}\nfn main() -> u64 {{ ap(|x| x.len()) }}");
    no_check(&source, "AFFINE_USE_AFTER_MOVE", "'v'");
}

const LOG: &str = "effect Log { fn note(x: u64) -> u64; }
struct S { n: u64 }
table T { n: u64 }
fn eat(take v: Vec<u64>) -> u64 { v.len() }
fn grow(mut v: Vec<u64>) -> u64 { v.push(1); v.len() }
fn work(v: Vec<u64>) -> u64 uses { Log } { let n = Log.note(1); v.len() + n }
fn pops(mut v: Vec<u64>) -> u64 uses { Log } { let n = v.len(); Log.note(1); n - v.len() }
fn read(v: Vec<u64>) -> u64 uses { Log } requires { v.len() == 2000 } ensures |r| { r >= 0 } { Log.note(1); v.get(1500) }
fn keep(x: u64) -> u64 uses { T } { let k = T.insert(x); T.len() }";

#[test]
fn a_handler_and_the_code_it_handles_do_not_both_use_a_container_that_goes_away() {
    let refuse = |words: &str, bodies: &[&str]| {
        for body in bodies {
            let source = format!("module m\n{LOG}\nfn main() -> u64 {{ {body} }}");
            no_check(&source, "MVS_ALIASING_VIOLATION", words);
        }
    };
    refuse(
        "changes 'v', which the handled expression uses",
        &[
            "let mut v = Vec.new(); for i in 0..2000 { v.push(i); } handle read(v) with Log { note(x) => if x > 0 { v.clear(); 1 } else { 0 } }",
            "let mut v = [1, 2]; handle pops(mut v) with Log { note(x) => v.pop() }",
            "let mut v = [1, 2]; handle work(v) with Log { note(x) => grow(mut v) }",
            "let mut v = [1, 2]; handle work(v) with Log { note(x) => if x == 1 { v[0] = 9; 1 } else { 0 } }",
            "let mut v = [1, 2]; let w = v; handle work(w) with Log { note(x) => grow(mut v) }",
        ],
    );
    refuse(
        "but the handled expression moves it",
        &[
            "let v = [1, 2]; handle eat(take v) + Log.note(1) with Log { note(x) => v.len() }",
            "let v = [1, 2]; let w = v; handle eat(take v) + Log.note(1) with Log { note(x) => w.len() }",
            "let mut v = [1, 2]; handle if true { let n = eat(take v); v = [3]; Log.note(n) } else { 0 } with Log { note(x) => v.len() }",
        ],
    );
}

#[test]
fn a_handler_uses_what_is_around_it_and_can_fill_a_table() {
    let cases = [
        (
            "let mut m = Map<u64, u64>.new(); let r = handle Log.note(4) with Log { note(x) => if x > 0 { m.set(x, 1); 1 } else { 0 } }; r + m.len()",
            2,
        ),
        (
            "let mut s = new S { n: 1 }; let r = handle Log.note(4) with Log { note(x) => if x > 0 { s.n = 9; 1 } else { 0 } }; r * 10 + s.n",
            11,
        ),
        (
            "let mut n = 0; let r = handle Log.note(4) with Log { note(x) => if x > 0 { n += x; n } else { 0 } }; r * 10 + n",
            40,
        ),
        (
            "let mut v = [1, 2]; handle grow(mut v) + Log.note(1) with Log { note(x) => v.len() }",
            6,
        ),
        (
            "let mut v = [1, 2]; let w = v.clone(); handle grow(mut v) + Log.note(1) with Log { note(x) => w.len() }",
            5,
        ),
        (
            "let mut v = [1, 2]; let g = |x| v.len() + x; handle grow(mut v) + Log.note(1) with Log { note(x) => g(x) }",
            7,
        ),
        (
            "let mut n = 1; handle if n == 1 { n = 5; Log.note(1) } else { 0 } with Log { note(x) => n + x }",
            2,
        ),
        (
            "let v = [1, 2]; let k = 5; handle work(v) with Log { note(x) => v[0] + k + x }",
            9,
        ),
        (
            "let v = [1, 2]; handle work(v) with Log { note(x) => if x > 0 { let mut n = 3; n += x; let mut w = [n]; w.push(v[1]); w[0] + w[1] } else { 0 } }",
            8,
        ),
        (
            "let mut v = [1, 2]; let r = handle work(v) with Log { note(x) => v.len() + x }; v.push(5); r * 10 + v.len()",
            53,
        ),
        (
            "let v = [1, 2]; let r = handle work(v) with Log { note(x) => v.len() }; r * 10 + eat(take v)",
            42,
        ),
        (
            "let mut v = [1, 2]; let n = v.len(); handle grow(mut v) + Log.note(1) with Log { note(x) => n + x }",
            6,
        ),
        (
            "let mut v = [1, 2]; let w = [7]; handle grow(mut v) + Log.note(1) with Log { note(x) => w[0] + x }",
            11,
        ),
    ];
    runs(&all_cases(LOG, "", &cases), ALL, "13");
    // Wasm has no tables.
    let tables = [
        (
            "let r = handle Log.note(4) + Log.note(5) with Log { note(x) => if x > 0 { let k = T.insert(x); T[k].n } else { 0 } }; r * 10 + T.len()",
            92,
        ),
        (
            "T.clear(); let r = handle Log.note(4) + Log.note(5) with Log { note(x) => keep(x) }; r * 10 + T.sum(n)",
            39,
        ),
    ];
    runs(&all_cases(LOG, "T", &tables), ALL, "2");
    let own = "handle Log.note(1) * 10 + Log.note(2) with Log { note(x) => if x > 1 { let mut n = 3; n += x; n } else { x + 1 } }";
    agree_all("effect Log { fn note(x: u64) -> u64; }", "", &[(own, 25)]);
}

#[test]
fn an_element_does_not_leave_its_container() {
    let lists = "fn lists() -> Map<u64, Vec<u64>> { let mut m = Map<u64, Vec<u64>>.new(); m.set(1, [7, 8]); m }";
    for body in [
        "if true { let m = p; m.get_or(1, [0]) } else { [0] }",
        "if true { let m: Map<u64, Vec<u64>> = p; m.get_or(1, [0]) } else { [0] }",
        "if true { [0] } else { let m = p; if true { m.get_or(1, [0]) } else { [0] } }",
        "match p { let m => m.get_or(1, [0]) }",
        "match 1 { 1 => if true { let m = p; m.get_or(1, [0]) } else { [0] }, _ => [0] }",
        "if true { let m = p; return m.get_or(1, [0]); } else { [0] }",
    ] {
        let source = format!(
            "module m\n{lists}\nfn f(p: Map<u64, Vec<u64>>) -> Vec<u64> {{ {body} }}
             fn main() -> u64 {{ let l = lists(); let v = f(l); v.len() }}"
        );
        no_check(
            &source,
            "MVS_BORROW_ESCAPE_RETURN",
            "borrowed container element",
        );
    }
    let ends = "let v = if true { let m = lists(); m.get_or(1, [0]) } else { [0] }; v.len()";
    let source = format!("module m\n{lists}\nfn main() -> u64 {{ {ends} }}");
    no_check(&source, "MVS_BORROW_ESCAPE_RETURN", "where 'm' ends");
    agree_all(
        lists,
        "",
        &[
            (
                "let l = lists(); let d = [0]; let v = if true { l.get_or(1, d) } else { l.get_or(2, d) }; v[1] * 10 + l.len()",
                81,
            ),
            (
                "let l = lists(); let d = [0]; let n = if true { let m = lists(); m.get_or(1, d).len() } else { 0 }; n + l.len()",
                3,
            ),
        ],
    );
}

#[test]
fn a_closure_does_not_keep_what_it_borrows() {
    not_owned(
        "MVS_MOVE_FROM_BORROW",
        "'v'",
        &[
            "let v = mk(1); let c = || [v]; let a = c(); let b = c(); a.len() + b.len()",
            "let v = mk(1); let c = |x| if x > 0 { let mut m = Map<u64, Vec<u64>>.new(); m.set(x, v); m.len() } else { 0 }; c(1) + c(2)",
        ],
    );
}

#[test]
fn a_value_with_one_owner_at_a_time_runs() {
    let items = format!(
        "{OWNERS}fn ap(g: fn(Vec<u64>) -> u64) -> u64 {{ let v = mk(1); g(v) + v[0] }}
         fn apt(g: fn(Vec<u64>) -> u64) -> u64 {{ let v = mk(1); g(take v) }}"
    );
    agree_all(
        &items,
        "",
        &[
            ("let v = mk(40); let w = mk(7); both(w, take v)", 9),
            ("let v = mk(40); both(v, take mk(v[0])) + v.len()", 44),
            (
                "let h = new H { v: mk(40) }; h.join(take new H { v: mk(3) }) + h.end()",
                44,
            ),
            (
                "let h = new H { v: mk(1) }; let mut n = 5; n = h.v.get(1); n + eath(take h)",
                4,
            ),
            (
                "let h = new H { v: mk(1) }; let mut o = mk(5); o = mk(h.v.get(1)); o[0] + eath(take h)",
                4,
            ),
            (
                "let q = mkq(1); let n = match q { Q.A as d => d.v.get(1), Q.B => 9 }; n + eatq(take q)",
                4,
            ),
            (
                "let q = mkq(1); match q { Q.A as d => d.v.len() + eatq(take q), Q.B => 9 }",
                4,
            ),
            (
                "let q = mkq(1); let w = match q { Q.A as d => d.v, Q.B => mk(5) }; eat(take w)",
                2,
            ),
            (
                "let v = mk(1); let w = if v[0] == 1 { v } else { mk(5) }; eat(take w)",
                2,
            ),
            (
                "let v = mk(1); let w = mk(6); handle E.two(w, take v) with E { op(v) => 1, two(w, v) => w[0] + v.len() }",
                8,
            ),
            ("ap(|x| x.len()) * 10 + apt(|x| x.len())", 32),
        ],
    );
    let tiers = [
        ("let v = mk(1); let n = @server { eat(take v) }; n + 1", 3),
        (
            "let v = mk(1); let n = @server { v.len() }; n + eat(take v)",
            4,
        ),
    ];
    runs(&all_cases(&items, "Net", &tiers), ALL, "2");
    let tasks = [(
        "let q = mkq(1); let c = Channel<Q>.new(2); c.send(take q); let r = c.recv(); match r { Q.A as d => d.v.get(1), Q.B => 9 }",
        2,
    )];
    runs(&all_cases(&items, "Task", &tasks), ALL, "1");
}
