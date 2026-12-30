//! A container has one owner. When it is moved, no other name for it can be used.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::{refused, runs, ALL, ENGINES};
use std::time::{Duration, Instant};

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

const HEAD: &str = r#"module m
struct H { v: Vec }
enum Q { A { v: Vec }, B }
fn mk(n: u64) -> Vec { [n, n + 1] }
fn mkq(n: u64) -> Q { Q.A { v: mk(n) } }
fn eat(take v: Vec) -> u64 { v.len() }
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
        "let v = mk(1); let w = v; let h = H { v: v }; w[0]",
        "let v = mk(1); let w = v; if w[0] == 1 { eat(take v); } w[0]",
        "let v = mk(1); let mut w = mk(5); if v[0] == 1 { w = v; } eat(take v); w[0]",
        "let v = mk(1); let mut w = mk(5); if v[0] == 1 { w = v; } else { w = mk(3); } eat(take w); v[0]",
        "let v = mk(1); let w = v; let g = |x| w[0] + x; eat(take v); g(1)",
        "let v = mk(1); let g = |x| v[0] + x; let k = g; eat(take v); k(1)",
        // The closure changes only its own copy of `v`.
        "let mut v = mk(1); let w = v; let g = |x| if x > 5 { v = [x]; x } else { 0 }; g(1); eat(take w); v[0]",
        "let q = mkq(1); match q { Q.A(p) => if 1 == 1 { eatq(take q); p.v.len() } else { 0 }, Q.B => 9 }",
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
        ("let v = mk(1); let w = v; let n = eat(take v); END n + j[0]", "79"),
        ("let mut v = mk(1); let w = v; v = mk(8); let n = eat(take v); END w[0] + j[0]", "78"),
        ("let mut v = mk(1); let w = v; v = mk(8); let n = eat(take w); END v[0] + j[0]", "85"),
        ("let v = mk(1); let mut w = mk(5); w = v; w = mk(9); let n = eat(take v); END w[0] + j[0]", "86"),
        (
            "let mut a = mk(1); let mut b = mk(5); let t = a; a = b; b = t; let n = eat(take a); END b[0] + j[0]",
            "78",
        ),
        (
            "let mut a = mk(1); let mut b = mk(5); for i in 0..3 { let t = a; a = b; b = t; } END a[0] * 100 + b[0]",
            "501",
        ),
        (
            "let mut w = mk(5); for i in 0..3 { let v = mk(i); let o = w; w = v; eat(take o); } END w[0] + j[0]",
            "79",
        ),
        ("let v = mk(1); if v[0] == 9 { let w = v; return eat(take w); } END v[0] + j[0]", "78"),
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
            "let mut a = mk(5); let mut b = mk(1); if a[0] > b[0] { let t = a; a = b; b = t; } let n = eat(take a); END b[0] * 100 + j[0]",
            "577",
        ),
        (
            "let mut a = mk(1); let mut b = mk(5); for i in 0..3 { let t = a; a = b; b = t; } let n = eat(take a); END b[0] * 100 + j[0]",
            "177",
        ),
        (
            "let mut a = mk(1); let mut b = mk(2); let mut i = 0; while i < 6 { i += 1; let c = mk(a[0] + b[0]); let o = a; a = b; b = c; eat(take o); } END b[0] * 100 + j[0]",
            "3477",
        ),
    ]);
}

#[test]
fn a_new_value_replaces_one_that_was_moved() {
    gives(&[
        ("let mut a = mk(1); let t = a; eat(take t); a = mk(9); END a[0] * 100 + j[0]", "977"),
        ("let mut a = mk(1); eat(take a); a = mk(9); END a[0] * 100 + j[0]", "977"),
        ("let mut a = mk(1); let mut n = 0; for i in 0..4 { if i % 2 == 0 { n += eat(take a); a = mk(i); } } END n * 1000 + a[0] * 100 + j[0]", "4277"),
        (
            "let mut buf = mk(0); let c = Channel<Vec<u64>>.new(4); for i in 0..3 { buf.push(i); let full = buf; c.send(take full); buf = Vec.new(); } END let r = c.recv(); r.len() * 1000 + buf.len() * 100 + j[0]",
            "3077",
        ),
        (
            "let mut n = 0; let mut w = mk(9); for i in 0..4 { let v = mk(i); w = v; if i % 2 == 0 { n += eat(take v); END continue; } n = n * 100 + w[0]; } n",
            "20303",
        ),
        ("let mut w = mk(5); for i in 0..3 { let v = mk(i); w = v; eat(take v); } END j[0]", "77"),
        (
            "let mut w = mk(5); while w.len() > 0 { let t = mk(1); w = t; eat(take t); break; } END j[0]",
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
            "let mut t = 0; for i in 0..4 { let v = mk(i); let w = v; if i % 2 == 0 { t += eat(take w); continue; } t += v[1] + w[0]; } END t * 100 + j[0]",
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
    moved(&["let v = mk(1); let k = |x| v[0] + x; let g = |x| if x > 0 { let n = k(x); let k = |y| y + 1; k(n) } else { 0 }; eat(take v); g(1)"]);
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
        ("", "let h = H { f: SRC }; h.f.first()"),
        (
            "",
            "match E.A { f: SRC } { E.A(x) => x.f.first(), E.B => 0 }",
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

    for (ty, new) in [("Vec", "[n, n + 1]"), ("V", "V { v: [n, n + 1] }")] {
        for (out, code) in places {
            // Only a struct has methods of its own.
            if ty == "Vec" && code.contains("done()") {
                continue;
            }
            let program = |src: &str| {
                let setup = "let mut m = Map<u64, T>.new(); m.set(1, mk(1));
                    let p = H { f: mk(1) }; let n = m.len();";
                let out = match out {
                    "" => String::new(),
                    code => format!("fn out() -> T {{ {setup} {code} }}"),
                };
                let first = if ty == "Vec" { "get(0)" } else { "v.get(0)" };
                format!(
                    "module m
                     struct V {{ v: Vec }}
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
