//! `continue` and `break` drop what was made since the start of the body of their loop, and nothing
//! else, on every engine.
use crate::engines;
use crate::support;
use axiom::{parser::parse_module, runtime::Interpreter};
use engines::{ALL, ENGINES, agree_all, all_cases, no_check, runs};
use support::cli;

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

const FNS: &str = r#"
struct P { v: Vec<u64>, n: u64 }
enum O { Has { v: Vec<u64> }, No }
fn mk(i: u64) -> Vec<u64> { let mut v: Vec<u64> = []; v.push(i); v.push(i + 1); v }
fn eat(take v: Vec<u64>) -> u64 { v.len() }
fn len(v: Vec<u64>) -> u64 { v.len() }
fn opt(i: u64) -> O { if i == 1 { O.No } else { new O.Has { v: mk(i) } } }
fn twice(f: fn(u64) -> u64) -> u64 { f(1) + f(2) }
"#;

/// A program with a function for each body. `main` returns the number of bodies when each one gives
/// its value and leaves no allocation.
fn no_leaks(cases: &[(&str, u64)]) -> String {
    let bodies: String = (cases.iter().enumerate())
        .map(|(nth, (body, _))| {
            format!("fn case_{nth}() -> u64 uses {{ Task }} {{ let mut s = 0; {body} s }}\n")
        })
        .collect();
    let checks: String = (cases.iter().enumerate())
        .map(|(nth, (_, value))| {
            format!(
                "let live_{nth} = Mem.live_allocs(); let got_{nth} = case_{nth}();
                 if got_{nth} != {value} {{ return 1{nth}000000 + got_{nth}; }}
                 if Mem.live_allocs() != live_{nth} {{ return 1{nth}999999; }}\n"
            )
        })
        .collect();
    let count = cases.len();
    format!("module m\n{FNS}{bodies}fn main() -> u64 uses {{ Mem, Task }} {{ {checks} {count} }}")
}

fn all_free(cases: &[(&str, u64)]) {
    let source = no_leaks(cases);
    runs(&source, ALL, &cases.len().to_string());
}

/// The lines that `main` prints, before the report of the engine.
fn prints(body: &str, lines: &[&str]) {
    prints_and_gives(
        &format!("fn main() -> u64 uses {{ Console, Task }} {{ {body} 7 }}"),
        lines,
        "7",
    );
}

fn prints_and_gives(items: &str, lines: &[&str], value: &str) {
    let source = format!(
        "module m
         struct G {{ id: u64 }}
         impl Drop for G {{ fn drop(self) uses {{ Console }} {{ Console.print(self.id); }} }}
         {items}"
    );
    for args in ALL {
        let (out, _) = cli(&source, args, 0);
        let printed: Vec<&str> = (out.lines())
            .filter(|line| line.parse::<u64>().is_ok())
            .collect();
        assert_eq!(printed, lines, "{args:?}: {items}\n{out}");
        assert!(
            out.trim_end().ends_with(&format!(" {value}")),
            "{args:?}: {items}\n{out}"
        );
    }
}

#[test]
fn an_exit_frees_what_the_body_of_the_loop_has_made() {
    all_free(&[
        (
            "for i in 0..10 { let v = [i, 1]; if i % 2 == 0 { continue; } s += v[1]; }",
            5,
        ),
        (
            "for i in 0..10 { let v = [\"a\", \"bcd\"]; if i == 7 { break; } if i > 1 { continue; } s += v[1].len(); }",
            6,
        ),
        (
            "for i in 0..10 { let p = new P { v: mk(i), n: i }; if i == 3 { continue; } if i > 5 { break; } s += p.n; }",
            12,
        ),
        (
            "for i in 0..10 { let mut k = Map<u64, u64>.new(); k[i] = 2; if i == 3 { continue; } s += k.get_or(i, 0); }",
            18,
        ),
        (
            "for i in 0..10 { let mut b = StrBuf.new(); b.push_str(\"ab\"); if i == 3 { continue; } s += b.as_str().len(); }",
            18,
        ),
        (
            "let mut i = 0; while len(mk(i)) == 2 { i += 1; let v = mk(i); if i == 2 { continue; } if i == 5 { break; } s += v[0]; }",
            8,
        ),
        (
            "for i in 0..6 { arena { let w = mk(i); if i == 2 { continue; } s += w[1]; } let v = mk(i); s += v[0]; }",
            31,
        ),
        (
            "for i in 0..6 { let v = mk(i); arena { let w = mk(i); if i == 2 { continue; } if i == 4 { break; } s += w[1]; } s += v[0]; }",
            11,
        ),
    ]);
}

#[test]
fn an_exit_in_a_closure_frees_what_the_body_of_the_loop_has_made() {
    // The interpreter frees nothing that a closure makes, with or without an exit.
    let body = "s = twice(|x| if x > 0 { let mut t = 0; for j in 0..4 { let v = [j, x]; if j == x { continue; } t += v[0]; } t } else { 0 });";
    let source = no_leaks(&[(body, 9)]);
    runs(&source, &ENGINES[1..], "1");
    runs(&source, &[LLVM], "1");
}

#[test]
fn an_exit_keeps_what_is_outside_of_the_loop() {
    all_free(&[
        (
            "for i in 0..5 { let v = mk(i); for j in 0..5 { let w = mk(j); if j == 1 { continue; } if j == 3 { break; } s += w[0]; } s += v[1]; }",
            25,
        ),
        (
            "let o = mk(7); for i in 0..5 { let v = mk(i); if i == 1 { continue; } if i == 3 { break; } s += v[0] + o[0]; } s += o[1];",
            24,
        ),
        (
            "for k in 0..3 { for x in mk(k) { let v = mk(x); if x == 1 { continue; } if x == 3 { break; } s += v[0]; } }",
            4,
        ),
        (
            "for k in 0..4 { let q = mk(k); for x in q { if x == 2 { break; } s += x; } if k == 1 { continue; } s += 100 + q[0]; }",
            314,
        ),
        (
            "let mut k = Map<u64, u64>.new(); k[1] = 2; k[3] = 4; for r in 0..3 { for (a, b) in k { let v = mk(a); if a == 1 { continue; } s += b + v[0]; } if r == 1 { break; } }",
            14,
        ),
        (
            "for i in 0..6 { let v = mk(i); if i > 1 { let v = mk(50); if i == 3 { continue; } s += v[0]; } s += v[0]; }",
            162,
        ),
        // The vectors made later do not share memory with the ones that are still in use.
        (
            "let o = mk(7); for i in 0..6 { let v = mk(i); if i == 2 { break; } } let mut a = mk(40); let mut b = mk(50); a[0] = 1; b[0] = 2; s = a[0] * 100 + b[0] * 10 + o[0];",
            127,
        ),
    ]);
}

#[test]
fn an_exit_drops_no_value_that_is_not_there() {
    all_free(&[
        // Made after the exit.
        (
            "for i in 0..6 { if i == 1 { continue; } let v = mk(i); if i == 2 { continue; } let w = mk(i); s += w[0] + v[0]; }",
            24,
        ),
        // Moved before it, on some turns or on all of them, or after it.
        (
            "for i in 0..6 { let v = mk(i); if i % 2 == 0 { s += eat(take v); } if i > 3 { continue; } s += 10; }",
            46,
        ),
        (
            "for i in 0..6 { let v = mk(i); let p = new P { v, n: 3 }; if i == 2 { continue; } s += p.n; }",
            15,
        ),
        (
            "for i in 0..6 { let v = mk(i); if i == 2 { continue; } s += eat(take v); }",
            10,
        ),
        // Borrowed on some turns.
        (
            "for i in 0..6 { let v = mk(i); let w = if i > 2 { mk(8) } else { v }; if i % 3 == 1 { continue; } s += w[0]; }",
            18,
        ),
    ]);
}

#[test]
fn an_exit_can_be_in_a_value() {
    all_free(&[
        (
            "for i in 0..4 { let x = if i == 1 { continue; 5 } else { i }; s += x + 1; }",
            8,
        ),
        (
            "let mut i = 0; while i < 4 { i += 1; let v = mk(i); let x = if i == 3 { break; 3 } else { v[1] }; s += x; }",
            5,
        ),
        (
            "for i in 0..6 { let v = mk(i); let x = if i == 2 { let t = mk(9); if t[0] == 9 { continue; } t } else { mk(i) }; s += x[1] + v[0]; }",
            31,
        ),
        (
            "for i in 0..4 { let v = mk(i); s += match i { 1 => if v[0] == 1 { continue; 5 } else { 3 }, _ => v[1] }; }",
            8,
        ),
        (
            "for i in 0..6 { let o = opt(i); s += match o { O.Has as h => if i == 2 { continue; 5 } else { len(h.v) }, O.No => 100 }; }",
            108,
        ),
        // With temporaries in the same statement.
        (
            "for i in 0..6 { s += len(mk(i)) + (if i == 2 { continue; 5 } else { 1 }); }",
            15,
        ),
        (
            "for i in 0..6 { if len(mk(i)) + (if i == 2 { continue; 5 } else { 1 }) == 3 { s += 1; } }",
            5,
        ),
        (
            "for i in 0..6 { let z = len(mk(i)) + len(if i == 2 { continue; mk(1) } else { mk(2) }); s += z; }",
            20,
        ),
        (
            "for i in 0..6 { s += len(mk(i)) + (if i == 2 { continue; 5 } else { 1 }) + len(mk(3)); }",
            25,
        ),
        (
            "for i in 0..6 { s += match opt(i) { O.Has as h => if i == 2 { continue; 5 } else { len(h.v) }, O.No => 1 }; }",
            9,
        ),
        // The condition of a loop is not in the body of the loop.
        (
            "for i in 0..4 { let v = mk(i); let mut n = 0; while (if i == 1 { continue; true } else { n < 2 }) { let w = mk(n); n += 1; s += w[0]; } s += v[0]; }",
            8,
        ),
    ]);
}

/// What a variable outside of the block still points into is not freed with the block. The new
/// buffer or vector after it would get that memory.
#[test]
fn a_view_outlives_the_block_of_its_owner() {
    let text = [
        "let mut o = \"\"; FOR { o = b.as_str(); EXIT } } NEW s = o.byte_at_or(0, 0);",
        "let mut o = \"\"; FOR { let t = b.as_str(); o = f\"{t}\"; EXIT } } NEW s = o.byte_at_or(0, 0);",
        "let mut o = \"\"; FOR { o = same(b.as_str()); EXIT } } NEW s = o.byte_at_or(0, 0);",
        "let mut o = \"\"; FOR { o = text(b); EXIT } } NEW s = o.byte_at_or(0, 0);",
        "let mut o: Vec<str> = []; FOR { o.push(b.as_str()); EXIT } } NEW s = o[0].byte_at_or(0, 0);",
        "let mut o: Vec<str> = []; FOR { add(mut o, b.as_str()); EXIT } } NEW s = o[0].byte_at_or(0, 0);",
        "let mut o = new Name { s: \"\" }; FOR { o = new Name { s: b.as_str() }; EXIT } } NEW s = o.s.byte_at_or(0, 0);",
        "let mut o = new Name { s: \"\" }; FOR { o.s = b.as_str(); EXIT } } NEW s = o.s.byte_at_or(0, 0);",
        "let mut o = mk(0); for i in 0..3 { let v = mk(96 + i); if i == 1 { o = take v; EXIT } } let z = mk(40); s = o[0] + z[0] - 40;",
        "let mut o = mk(0); for i in 0..3 { let p = new P { v: mk(96 + i), n: i }; if i == 1 { o = p.v.clone(); EXIT } } let z = mk(40); s = o[0] + z[0] - 40;",
    ];
    let cases: Vec<String> = (text.iter())
        .flat_map(|body| ["break;", "continue;", ""].map(|exit| body.replace("EXIT", exit)))
        .map(|body| {
            body.replace(
                "FOR",
                "for i in 0..2 { let mut b = StrBuf.new(); b.push_str(\"abcd\"); if i == 1",
            )
            .replace("NEW", "let mut c = StrBuf.new(); c.push_str(\"zzzz\");")
        })
        .collect();
    let bodies: String = (cases.iter().enumerate())
        .map(|(nth, body)| format!("fn case_{nth}() -> u64 {{ let mut s = 0; {body} s }}\n"))
        .collect();
    let checks: String = (0..cases.len())
        .map(|nth| format!("if case_{nth}() != 97 {{ return 1{nth}000000; }}\n"))
        .collect();
    let count = cases.len().to_string();
    let source = format!(
        "module m\n{FNS}
         struct Name {{ s: str }}
         fn same(s: str) -> str {{ s }}
         fn text(b: StrBuf) -> str {{ b.as_str() }}
         fn add(mut all: Vec<str>, s: str) {{ all.push(s); }}
         {bodies}fn main() -> u64 {{ {checks} {count} }}"
    );
    runs(&source, ENGINES, &count);
    runs(&source, &[LLVM], &count);
    let second_name = source.replace("o = take v;", "o = v;");
    no_check(&second_name, "CONTAINER_ALIAS", "'o' and 'v'");

    // These are no views: numbers, new text, and text that a map copies.
    all_free(&[
        (
            "let mut o = mk(9); for i in 0..5 { let p = new P { v: mk(i), n: i }; s += len(p.v); if i == 3 { break; } } s += o[0];",
            17,
        ),
        (
            "let mut o = \"\"; for i in 0..5 { let p = new P { v: mk(i), n: i }; o = f\"n{p.n}\"; if i == 3 { break; } } s = o.len();",
            2,
        ),
        (
            "let mut o = \"\"; for i in 0..5 { let mut b = StrBuf.new(); b.push_str(\"ab\"); o = f\"{b.as_str()}x\"; if i == 3 { break; } } s = o.len();",
            3,
        ),
        (
            "let mut o = Map<str, u64>.new(); for i in 0..5 { let mut b = StrBuf.new(); b.push_str(\"ab\"); o[b.as_str()] = i; if i == 3 { break; } } s = o.get_or(\"ab\", 0);",
            3,
        ),
        (
            "for i in 0..5 { let mut t = \"\"; let mut b = StrBuf.new(); b.push_str(\"ab\"); t = b.as_str(); if i == 3 { continue; } s += t.len(); }",
            8,
        ),
    ]);
}

#[test]
fn drop_runs_once_with_the_last_value_first() {
    prints(
        "for i in 0..3 { let g = new G { id: i }; if i == 1 { continue; } if i == 2 { break; } Console.print(100 + i); }",
        &["100", "0", "1", "2"],
    );
    prints(
        "let o = new G { id: 90 };
         for i in 0..2 {
             let a = new G { id: 10 + i };
             let b = new G { id: 20 + i };
             for j in 0..3 {
                 let c = new G { id: 30 + j };
                 if j == 1 { let d = new G { id: 40 }; if i == 0 { continue; } break; }
             }
             if i == 0 { let e = new G { id: 50 }; continue; }
             Console.print(60);
         }",
        &[
            "30", "40", "31", "32", "50", "20", "10", // i == 0
            "30", "40", "31", "60", "21", "11", "90",
        ],
    );
    prints(
        "for i in 0..2 { let a = new G { id: i }; arena { let b = new G { id: 10 + i }; if i == 0 { continue; } } Console.print(60); }",
        &["10", "0", "11", "60", "1"],
    );
    prints(
        "for i in 0..2 { let a = new G { id: i }; let x = if i == 0 { continue; 5 } else { 6 }; Console.print(60 + x); }",
        &["0", "66", "1"],
    );
}

#[test]
fn a_server_block_drops_each_value_once() {
    let source = "module m
        struct G { id: u64 }
        impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
        fn eat(take g: G) -> u64 uses { Console } { g.id }
        @client fn takes(k: u64) -> u64 uses { Console, Net } {
            let g = new G { id: k }; let n = @server { eat(take g) }; n + 1
        }
        @client fn makes(k: u64) -> u64 uses { Console, Net } {
            let g = new G { id: k }; @server { let s = new G { id: k + 1 }; g.id + s.id }
        }
        @client fn can_take(k: u64) -> u64 uses { Console, Net } {
            let g = new G { id: k }; let n = @server { if k > 20 { eat(take g) } else { 0 } }; n + 1
        }
        fn main() -> u64 uses { Console, Net } { takes(10) + makes(20) + can_take(30) + can_take(4) }";
    for args in engines::ALL {
        let (out, _) = cli(source, args, 0);
        let printed: Vec<&str> = (out.lines())
            .filter(|line| line.parse::<u64>().is_ok())
            .collect();
        assert_eq!(printed, ["10", "21", "20", "30", "4"], "{args:?}\n{out}");
        assert!(out.trim_end().ends_with(" 84"), "{args:?}\n{out}");
    }
}

/// The checker refuses to use a variable after a branch that moves it, also when that branch
/// leaves the loop. The drops have to be right without it.
#[test]
fn an_exit_does_not_drop_what_its_branch_moved() {
    let cases = &[
        (
            "for i in 0..6 { let v = mk(i); let w = mk(1); if i == 2 { s += eat(take v); continue; } s += v[0] + w[0]; }",
            20,
        ),
        (
            "let o = mk(1); for i in 0..6 { let v = mk(i); if i == 3 { s += eat(take o); break; } s += v[1]; }",
            8,
        ),
        (
            "let o = mk(1); for i in 0..6 { let v = mk(i); if i == 9 { s += eat(take o); break; } s += v[1]; } s += 100;",
            121,
        ),
        (
            "let o = mk(1); for i in 0..6 { s += eat(take o); break; }",
            2,
        ),
        (
            "for i in 0..6 { let v = mk(i); for j in 0..3 { if j == i { s += eat(take v); break; } s += 10; } }",
            126,
        ),
    ];
    let module = parse_module(&no_leaks(cases)).unwrap();
    let value = Interpreter::new(&module, 1).call_fn("main", &mut []);
    assert_eq!(value.unwrap().as_i128(), Some(cases.len() as i128));
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    {
        let native = axiom::codegen_x86_64::jit_run_native(&module).unwrap();
        assert_eq!(native.value.display(), cases.len().to_string());
    }
}

#[test]
fn a_return_in_a_par_for_keeps_what_is_outside_of_the_loop() {
    all_free(&[
        (
            "let v = [1, 2]; par_for i in 0..4 { if i < 2 { return; } } s += v.len();",
            2,
        ),
        (
            "let mut v: Vec<u64> = []; v.push(1); let mut m = Map<u64, u64>.new(); m[1] = 2;
          let mut b = StrBuf.new(); b.push_str(\"abc\"); let c = Channel<u64>.new(); c.send(7);
          par_for i in 0..64 { if i % 2 == 0 { return; } }
          s += v.len() + m.len() * 10 + b.len() * 100 + c.recv() * 1000;",
            7311,
        ),
        (
            "let v = mk(1); par_for i in 0..(if v.len() == 2 { return 5; } else { 8 }) { if i == 1 { return; } } s += 1;",
            5,
        ),
        (
            "let v = mk(1); par_for i in 0..4 { if i == 1 { return; } } if v.len() == 2 { return 6; } s += v.len();",
            6,
        ),
    ]);
}

#[test]
fn a_return_in_a_par_for_keeps_what_is_in_the_blocks_around_it() {
    all_free(&[
        (
            "let v = mk(1); for k in 0..5 { let u = mk(k); par_for i in 0..8 { if i % 2 == 0 { return; } } if k == 1 { continue; } if k == 3 { break; } s += u.len(); } s += v.len();",
            6,
        ),
        (
            "let v = mk(1); par_for i in 0..8 { let w = mk(i); par_for j in 0..4 { let q = mk(j); if j < 2 { return; } } if w.len() != 2 || i == 3 { return; } } s += v.len();",
            2,
        ),
        (
            "let v = mk(1); arena { let u = mk(4); par_for i in 0..8 { if i % 2 == 0 { return; } } s += u.len(); } s += v.len();",
            4,
        ),
        (
            "let v = mk(1); s += match v.len() { 2 => if v[0] == 1 { par_for i in 0..8 { if i % 2 == 0 { return; } } v.len() } else { 0 }, _ => 0 };",
            2,
        ),
        (
            "let c = Channel<u64>.new(); spawn { let v = mk(1); par_for i in 0..8 { if i % 2 == 0 { return; } } c.send(v.len()); } s += c.recv(); Task.join_all(); s += c.len();",
            2,
        ),
    ]);
}

#[test]
fn a_parallel_block_drops_what_it_has_made_and_keeps_the_rest() {
    all_free(&[
        ("let base = mk(1); let mut out = mk(3); let mut a = 0; let mut b = 0;
          parallel { let v = mk(7); a = base.len(); out.push(9); if base.len() < 9 { let w = mk(4); b = w.len(); } }
          s = a * 100 + b * 10 + out.len();", 223),
        ("for i in 0..2 { let v = mk(1); let w = mk(2); let mut a = 5; let mut b = 0;
          parallel { if i == 1 { a = eat(take v); } b = w.len(); } s += a * 10 + b; }", 74),
        ("for i in 0..3 { let x = mk(1); parallel { let y = mk(2); if i == 1 { break; } let z = 1; } s += x.len(); }", 2),
    ]);
    prints(
        "let outer = new G { id: 1 }; let mut n = 0;
         parallel { let g = new G { id: 2 }; n = outer.id; }
         Console.print(3);",
        &["2", "3", "1"],
    );
}

#[test]
fn a_return_in_a_par_for_frees_what_the_turn_has_made() {
    all_free(&[
        (
            "let v = [1, 2, 3]; par_for i in 0..64 { let w = [i, i]; for x in v { if x == 2 { return; } } } s += v.len();",
            3,
        ),
        (
            "let v = mk(1); par_for i in 0..8 { let w = mk(i); if i % 2 == 0 { let ignored = eat(take w); return; } let q = mk(i); if i == 3 { let ignored = len(q); return; } } s += v.len();",
            2,
        ),
        (
            "let v = mk(1); par_for i in 0..8 { let w = mk(i); let mut k = 0; while k < 5 { let q = mk(k); k += 1; if k == 2 { continue; } if i == 1 { break; } if k == 4 { return; } } } s += v.len();",
            2,
        ),
        (
            "let v = mk(1); par_for i in 0..8 { let u = mk(i); arena { let w = mk(i); if i % 2 == 0 { return; } } } s += v.len();",
            2,
        ),
    ]);
}

#[test]
fn a_return_in_a_par_for_runs_no_drop_of_the_function() {
    prints_and_gives(
        "fn main() -> u64 uses { Console, Task } {
             let g = new G { id: 3 };
             par_for i in 0..4 { for j in 0..3 { if j == 1 { return; } } }
             par_for i in 0..4 { return; }
             Console.print(100);
             g.id
         }",
        &["100", "3"],
        "3",
    );
    // One turn, so that the order of the lines is known.
    prints(
        "let g = new G { id: 3 }; par_for i in 0..1 { let h = new G { id: 50 }; if i == 0 { return; } }
         for k in 0..2 { let q = new G { id: 60 + k }; par_for i in 0..4 { return; } }",
        &["50", "60", "61", "3"],
    );
}

const HALF: &str = "effect E { fn op(x: u64) -> u64; }
fn half(n: u64) -> Option<u64> { if n % 2 == 1 { None } else { Some(n / 2) } }
fn low(n: u64) -> Result<u64, str> { if n > 9 { Err(\"big\") } else { Ok(n) } }";

/// Each item is a function that a jump cannot leave from where it stands.
fn no_jump(code: &str, cases: &[(&str, &str)]) {
    for (item, place) in cases {
        let source = format!("module m\n{HALF}\n{item}\nfn main() -> u64 {{ 1 }}");
        no_check(&source, code, &format!("cannot leave {place}"));
    }
}

#[test]
fn a_question_mark_ends_only_a_function() {
    no_jump(
        "TRY_RETURN_MISMATCH",
        &[
            (
                "fn f(v: Vec<u64>) -> Option<u64> { let s = v.map(|x| half(x)?).sum(); Some(s) }",
                "a closure",
            ),
            (
                "fn f(n: u64) -> Option<u64> { let g = |x| half(x)?; let s = g(n); Some(s) }",
                "a closure",
            ),
            (
                "fn f() -> Option<u64> { let g = |x| if x > 1 { let h = |y| half(y)?; h(x) } else { 1 }; Some(g(4)) }",
                "a closure",
            ),
            (
                "fn f(v: Vec<u64>) -> Result<u64, str> { let s = v.map(|x| low(x)? + 1).sum(); Ok(s) }",
                "a closure",
            ),
            (
                "fn f(n: u64) -> Option<u64> uses { Task } { for i in 0..n { spawn { let k = half(i)?; } } Some(1) }",
                "a task",
            ),
            (
                "fn f(n: u64) -> Option<u64> { let r = handle E.op(n) with E { op(x) => half(x)? }; Some(r) }",
                "a handler",
            ),
            (
                "fn f(n: u64) -> Option<u64> uses { Net } { let r = @server { half(n)? }; Some(r) }",
                "a block of another tier",
            ),
            (
                "fn f(n: u64) -> Option<u64> requires { half(n)? > 0 } { Some(n) }",
                "a contract",
            ),
        ],
    );
}

#[test]
fn a_return_gives_a_value_of_the_code_it_ends() {
    for (item, place) in [
        (
            "fn f() -> str { let g = |x| if x == 2 { return \"abc\"; } else { x }; f\"{g(2)}\" }",
            "a closure",
        ),
        (
            "fn f(v: Vec<u64>) -> str { let s = v.map(|x| if x == 2 { return \"abc\"; } else { x }).sum(); f\"{s}\" }",
            "a closure",
        ),
        (
            "fn f() -> u64 { let g = |x| if x == 2 { return 5; } else { \"a\" }; g(2).len() }",
            "a closure",
        ),
        (
            "fn f() -> str { let r = handle E.op(3) with E { op(x) => if x == 3 { return \"abc\"; } else { 1 } }; f\"{r}\" }",
            "a handler",
        ),
    ] {
        let source = format!("module m\n{HALF}\n{item}\nfn main() -> u64 {{ 1 }}");
        no_check(
            &source,
            "RETURN_TYPE_MISMATCH",
            &format!("this `return` gives {place}"),
        );
    }
    no_jump(
        "RETURN_OUT_OF_BLOCK",
        &[
            (
                "fn f() -> u64 uses { Net } { let x = @server { if 1 == 1 { return 4; } 5 }; x + 10 }",
                "a block of another tier",
            ),
            (
                "fn f(x: u64) -> u64 requires { if x > 3 { return 1; } else { false } } { x }",
                "a contract",
            ),
            (
                "fn f() -> u64 { let mut i = 0; while i < 3 invariant { if i > 5 { return 7; } else { true } } { i += 1; } i }",
                "a contract",
            ),
        ],
    );
}

#[test]
fn an_exit_stays_in_the_code_of_its_loop() {
    no_jump(
        "BREAK_OUTSIDE_LOOP",
        &[
            (
                "fn f() -> u64 { let mut t = 0; for k in 0..3 { let g = |x| if x > 5 { 0 } else { if x == 1 { break; } x }; t += g(k); } t }",
                "a closure",
            ),
            (
                "fn f() -> u64 { let mut t = 0; for k in 0..3 { t += handle E.op(k) with E { op(x) => if x > 5 { 0 } else { if x == 1 { break; } x } }; } t }",
                "a handler",
            ),
            (
                "fn f() -> u64 uses { Net } { let mut t = 0; for k in 0..3 { t += @server { if k == 1 { break; } k }; } t }",
                "a block of another tier",
            ),
            (
                "fn f() -> u64 uses { Task } { let mut t = 0; for k in 0..3 { par_for i in 0..5 reduce(+: t) { if i == 2 { break; } t += i; } } t }",
                "a turn of `par_for`",
            ),
        ],
    );
    no_jump(
        "CONTINUE_OUTSIDE_LOOP",
        &[
            (
                "fn f() -> u64 { let mut t = 0; for k in 0..3 { let g = |x| if x > 5 { 0 } else { if x == 1 { continue; } x }; t += g(k); } t }",
                "a closure",
            ),
            (
                "fn f() -> u64 uses { Net } { let mut t = 0; for k in 0..3 { t += @server { if k == 1 { continue; } k }; } t }",
                "a block of another tier",
            ),
            (
                "fn f() -> u64 uses { Task } { let c = Channel<u64>.new(); for k in 0..3 { spawn { if k == 1 { continue; } c.send(k); } } Task.join_all(); c.len() }",
                "a task",
            ),
        ],
    );
}

#[test]
fn a_jump_inside_of_its_code_runs() {
    let items = format!(
        "{HALF}
         fn sum(v: Vec<u64>) -> Option<u64> {{ let mut s = 0; for x in v {{ s += half(x)?; }} Some(s) }}
         fn next(n: u64) -> Option<u64> {{ let a = half(n)?; let r = handle E.op(a) with E {{ op(x) => x + 1 }}; Some(r) }}
         fn call(g: fn(u64) -> u64) -> u64 {{ g(1) + g(2) }}"
    );
    agree_all(
        &items,
        "",
        &[
            (
                "let v = [10, 20, 30]; let g = |x| if x == 20 { return 1; } else { x }; v.map(g).sum()",
                41,
            ),
            (
                "let v = [10, 20, 30]; let g = |x| if x == 20 { return true; } else { x > 25 }; v.filter(g).sum()",
                50,
            ),
            (
                "let mut t = 0; for k in 0..5 { let g = |x| if x == 1 { return 50; } else { x }; t += g(k); } t",
                59,
            ),
            ("call(|x| if x == 2 { return 50; } else { x })", 51),
            (
                "let r = handle E.op(3) + 100 with E { op(x) => if x == 3 { return 7; } else { 1 } }; r + 1000",
                1107,
            ),
            (
                "let r = comptime(if 1 == 1 { return 7; } else { 5 }); r + 1",
                8,
            ),
            (
                "let g = |n| if n > 0 { let mut s = 0; for i in 0..n { if i == 1 { continue; } if i == 4 { break; } s += i; } s } else { 0 }; g(9)",
                5,
            ),
            (
                "sum([2, 4]).unwrap_or(100) + sum([2, 3]).unwrap_or(100)",
                103,
            ),
            ("next(4).unwrap_or(50) * 100 + next(3).unwrap_or(50)", 350),
            (
                "let v = [2, 3, 4]; v.map(|x| half(x).unwrap_or(50)).sum()",
                53,
            ),
        ],
    );
    // Wasm does not make a text of a number.
    let text = "module m
         fn f() -> str { let g = |x| if x == 2 { return 7; } else { x }; f\"{g(2)}{g(3)}\" }
         fn main() -> u64 { f().len() }";
    runs(text, ALL, "2");
    let tasks = [
        (
            "let mut t = 0; par_for i in 0..5 reduce(+: t) { for k in 0..9 { if k == 2 { break; } t += i; } } t",
            20,
        ),
        (
            "let c = Channel<u64>.new(); for k in 0..3 { spawn { if k == 1 { return; } c.send(k); } } Task.join_all(); c.len()",
            2,
        ),
    ];
    runs(&all_cases(&items, "Task", &tasks), ALL, "2");
    let tiers = [(
        "let x = @server { let mut s = 0; for i in 0..4 { if i == 2 { break; } s += 5; } s }; x",
        10,
    )];
    runs(&all_cases(&items, "Net", &tiers), ALL, "1");
}

#[test]
fn a_return_in_a_normal_loop_drops_what_the_function_has_made() {
    prints_and_gives(
        "fn f(k: u64) -> u64 uses { Console } {
             let a = new G { id: 1 };
             for i in 0..4 {
                 let b = new G { id: 10 + i };
                 if i == k { return i; } if i == 0 { continue; } if i == 2 { break; }
             }
             a.id + 50
         }
         fn main() -> u64 uses { Console } { f(1) * 100 + f(9) }",
        &["10", "11", "1", "10", "11", "12", "1"],
        "151",
    );
}
