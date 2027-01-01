//! The operands of an expression run from left to right, and each new value in them is dropped once.
use crate::engines;
use crate::support;
use engines::{ALL, no_check, runs};

/// `mk` prints 1000 and the number, `look` 3000, `eat` 4000, `p` 5000, and a drop only the number.
const FNS: &str = "module m
struct R { id: u64 }
impl Drop for R { fn drop(self) uses { Console } { Console.print(self.id); } }
impl R {
    fn add(self, a: u64, b: u64) -> u64 uses { Console } { look(self, a) + b }
    fn join(self, a: u64, take r: R) -> u64 uses { Console } { look(self, a) + eat(take r, 0) }
}
fn mk(n: u64) -> R uses { Console } { Console.print(1000 + n); new R { id: n } }
fn look(r: R, k: u64) -> u64 uses { Console } { Console.print(3000 + r.id); r.id + k }
fn eat(take r: R, k: u64) -> u64 uses { Console } { Console.print(4000 + r.id); r.id + k }
fn p(n: u64) -> u64 uses { Console } { Console.print(5000 + n); n }
fn three(a: u64, b: u64, c: u64) -> u64 { a * 100 + b * 10 + c }
fn check(n: u64) -> Result<u64, u64> { if n > 8 { Err(n) } else { Ok(n) } }
struct T { r: R, n: u64 }
enum E { A { t: T }, B }
fn len(v: Vec<u64>) -> u64 { v.len() }
fn vec(n: u64) -> Vec<u64> { [n, n + 1] }
fn put(take v: Vec<u64>, k: u64) -> u64 { v.len() + k }
";

/// `f` is a function that `main` calls with `true` and with `false`.
const TWICE: &str = "fn main() -> u64 uses { Console } { f(true) * 100 + f(false) }";

fn numbers(out: &str) -> String {
    let is_number = |line: &&str| line.parse::<u64>().is_ok();
    out.lines().filter(is_number).collect::<Vec<_>>().join(" ")
}

/// The numbers that `main` prints on every engine, and its value.
fn prints(items: &str, lines: &str, value: u64) {
    let source = format!("{FNS}{items}");
    for args in ALL {
        let (out, _) = support::cli(&source, args, 0);
        assert_eq!(numbers(&out), lines, "{args:?}: {items}\n{out}");
        assert!(
            out.trim_end().ends_with(&format!(" {value}")),
            "{args:?}: {items}\n{out}"
        );
    }
}

/// The numbers that `main` prints on every engine before it fails.
fn fails(items: &str, lines: &str) {
    let source = format!("{FNS}{items}");
    for args in ALL {
        let exit = if args[0] == "run" { 1 } else { 102 };
        let (out, _) = support::cli(&source, args, exit);
        assert_eq!(numbers(&out), lines, "{args:?}: {items}\n{out}");
    }
}

fn body_prints(body: &str, lines: &str, value: u64) {
    let main = format!("fn main() -> u64 uses {{ Console }} {{ {body} }}");
    prints(&main, lines, value);
}

fn gives(items: &str, value: u64) {
    runs(&format!("{FNS}{items}"), ALL, &value.to_string());
}

/// `body` adds to `s`, and leaves no allocation.
fn frees(body: &str, value: u64) {
    let source = format!(
        "fn work() -> u64 uses {{ Console }} {{ let mut s = 0; {body} s }}
         fn main() -> u64 uses {{ Console, Mem }} {{
             let live = Mem.live_allocs(); let s = work(); s * 10 + Mem.live_allocs() - live
         }}"
    );
    gives(&source, value * 10);
}

#[test]
fn a_new_value_waits_for_the_operands_on_its_left() {
    for (body, lines, value) in [
        (
            "mk(1).add(p(2), look(mk(3), 0))",
            "1001 5002 1003 3003 3001 3 1",
            6,
        ),
        (
            "mk(1).join(look(mk(2), 0), take mk(look(mk(3), 1)))",
            "1001 1002 3002 1003 3003 1004 3001 4004 4 3 2 1",
            7,
        ),
        (
            "mk(1).add(p(2), mk(3).add(p(4), mk(5).add(p(6), 0)))",
            "1001 5002 1003 5004 1005 5006 3005 3003 3001 5 3 1",
            21,
        ),
        (
            "let t = new T { r: mk(1), n: mk(2).add(p(3), mk(4).id) }; t.n",
            "1001 1002 5003 1004 3002 4 2 1",
            9,
        ),
        (
            "match new E.A { t: new T { r: mk(1), n: mk(2).add(p(3), look(mk(4), 0)) } } {
                 E.A as e => look(e.t.r, e.t.n), E.B => 0
             }",
            "1001 1002 5003 1004 3004 3002 3001 1 4 2",
            10,
        ),
        (
            "let s = f\"{p(1)}{mk(2).add(p(3), look(mk(4), 0))}{p(5)}\"; Str.to_u64(s)",
            "5001 1002 5003 1004 3004 3002 5005 4 2",
            195,
        ),
        (
            "let mut s = 0; for i in 0..2 { arena { s += mk(i).add(p(2), look(mk(3), 0)); } } s",
            "1000 5002 1003 3003 3000 3 0 1001 5002 1003 3003 3001 3 1",
            11,
        ),
    ] {
        body_prints(body, lines, value);
    }
}

#[test]
fn an_operand_keeps_its_value_when_a_later_one_changes_the_variable() {
    for (items, value) in [
        (
            "fn new(mut v: Vec<u64>) -> Vec<u64> { v = [10, 20, 30, 40, 50]; [7, 8] }
             fn g(v: Vec<u64>, k: u64) -> u64 { v.len() * 10 + k }
             fn main() -> u64 { let mut v = [1, 2, 3]; g(v, new(mut v).len()) }",
            32,
        ),
        (
            "struct H { v: Vec<u64>, n: u64 }
             fn change(mut h: H) -> u64 { h.n = 9; 3 }
             fn g(h: H, k: u64) -> u64 { h.n * 10 + k }
             fn main() -> u64 { let mut h = new H { v: [1], n: 1 }; g(h, [change(mut h), 5].len()) }",
            12,
        ),
        (
            "struct H { v: Vec<u64> }
             fn grow(mut v: Vec<u64>) -> Vec<u64> { v.push(9); vec(1) }
             fn main() -> u64 {
                 let mut o = new H { v: vec(3) }; let mut h = vec(3);
                 o.v.set(h.len() - 2, len(grow(mut h)));
                 o.v.get(0) * 10 + o.v.get(1)
             }",
            24,
        ),
    ] {
        gives(items, value);
    }
}

#[test]
fn a_container_shows_what_a_later_operand_does_with_it() {
    for (items, value) in [
        (
            "fn new(mut v: Vec<u64>) -> u64 { v = [10, 20, 30, 40, 50]; 2 }
             fn g(v: Vec<u64>, k: u64) -> u64 { v.len() * 10 + k }
             fn main() -> u64 { let mut v = [1, 2, 3]; g(v, new(mut v)) + v.len() * 1000 }",
            5032,
        ),
        (
            "fn new(mut v: Vec<u64>) -> u64 { v = [10, 20, 30, 40, 50]; 2 }
             fn main() -> u64 {
                 let mut v = [1, 2, 3]; let w = v.clone(); let k = new(mut v);
                 w.len() * 10 + v.len() * 100 + k
             }",
            532,
        ),
        (
            "fn grow(mut v: Vec<u64>) -> Vec<u64> { v.push(9); [1, 2] }
             fn g(v: Vec<u64>, k: u64) -> u64 { v.len() * 10 + k }
             fn main() -> u64 { let mut v = [1, 2, 3]; g(v, grow(mut v).len()) }",
            42,
        ),
        (
            "struct C { n: u64 }
             impl C { fn add(mut self, k: u64) -> u64 { self.n += k; self.n } }
             struct O { c: C }
             fn main() -> u64 {
                 let mut o = new O { c: new C { n: 5 } }; let r = o.c.add([1, 2, 3].len());
                 r * 100 + o.c.n
             }",
            808,
        ),
    ] {
        gives(items, value);
    }
    let second_name = "fn new(mut v: Vec<u64>) -> u64 { v = [10, 20]; 2 }
        fn main() -> u64 { let mut v = [1, 2, 3]; let w = v; let k = new(mut v); w.len() + k }";
    no_check(
        &format!("{FNS}{second_name}"),
        "CONTAINER_ALIAS",
        "'w' and 'v'",
    );
}

#[test]
fn a_value_for_a_call_is_dropped_when_a_later_operand_leaves() {
    for (f, lines, value) in [
        (
            "fn f(c: bool) -> u64 uses { Console } { eat(take mk(2), if c { return 7; } else { 1 }) }",
            "1002 2 1002 4002 2",
            703,
        ),
        (
            "fn f(c: bool) -> u64 uses { Console } { return eat(take mk(1), if c { return 7; } else { look(mk(2), 0) }); }",
            "1001 1 1001 1002 3002 2 4001 1",
            703,
        ),
        (
            "fn f(c: bool) -> u64 uses { Console } { let t = new T { r: mk(1), n: if c { return 7; } else { 2 } }; t.n }",
            "1001 1 1001 1",
            702,
        ),
        (
            "fn f(c: bool) -> u64 uses { Console } {
                 match new E.A { t: new T { r: mk(1), n: if c { return 7; } else { 2 } } } { E.A as e => e.t.n, E.B => 0 }
             }",
            "1001 1 1001 1",
            702,
        ),
        (
            "fn f(c: bool) -> u64 uses { Console } {
                 let mut v = Vec<u64>.new(); v.push(eat(take mk(1), if c { return 7; } else { 2 })); v[0]
             }",
            "1001 1 1001 4001 1",
            703,
        ),
        (
            "fn g(c: bool) -> Result<u64, u64> uses { Console } { Ok(eat(take mk(5), check(if c { 9 } else { 1 })?)) }
             fn f(c: bool) -> u64 uses { Console } { g(c).unwrap_or(7) }",
            "1005 5 1005 4005 5",
            706,
        ),
        (
            "fn f(c: bool) -> u64 uses { Console } {
                 let r = new R { id: 4 }; let mut x: u64 = 0;
                 if p(1) == 1 { x = eat(take r, if c { return 9; } else { 1 }); }
                 x + 50
             }",
            "5001 4 5001 4004 4",
            955,
        ),
        // Here the variable drops it.
        (
            "fn f(c: bool) -> u64 uses { Console } { let a = new R { id: 1 }; eat(take a, if c { return 7; } else { 1 }) }",
            "1 4001 1",
            702,
        ),
    ] {
        prints(&format!("{f}\n{TWICE}"), lines, value);
    }
    let turn = "s += eat(take mk(i), if i == 1 { continue; 5 } else { if i == 3 { break; 6 } else { 1 } });";
    for body in [
        format!("for i in 0..6 {{ {turn} }}"),
        format!("for i in 0..6 {{ arena {{ {turn} }} }}"),
        format!("let mut n = 0; while n < 6 {{ let i = n; n += 1; {turn} }}"),
    ] {
        body_prints(
            &format!("let mut s = 0; {body} s"),
            "1000 4000 0 1001 1 1002 4002 2 1003 3",
            4,
        );
    }
    frees(
        "for i in 0..5 { s += put(take vec(i), if i == 1 { continue; 5 } else { len(vec(i)) }); }",
        16,
    );
}

#[test]
fn a_value_that_a_call_took_is_not_dropped_again_when_the_statement_leaves() {
    let taken = "eat(take mk(1), look(mk(2), 0))";
    for (code, value) in [
        (
            format!("match {taken} {{ 3 => if c {{ return 7; }} else {{ 8 }}, _ => 9 }}"),
            708,
        ),
        (format!("if {taken} == 3 {{ if c {{ return 7; }} }} 8"), 708),
        (format!("{taken} + if c {{ return 7; }} else {{ 8 }}"), 711),
        (
            format!("three(0, {taken}, if c {{ return 7; }} else {{ 8 }})"),
            738,
        ),
        (
            format!("let mut v = [0, 0]; v[{taken} - 3] = if c {{ return 7; }} else {{ 8 }}; v[0]"),
            708,
        ),
        (
            format!("[{taken}, if c {{ return 7; }} else {{ 8 }}].len()"),
            702,
        ),
    ] {
        let f = format!("fn f(c: bool) -> u64 uses {{ Console }} {{ {code} }}\n{TWICE}");
        let call = "1001 1002 3002 4001 1 2";
        prints(&f, &format!("{call} {call}"), value);
    }
    prints(
        &format!(
            "fn g(c: bool) -> Result<u64, u64> uses {{ Console }} {{
                 Ok(check({taken} + p(if c {{ 6 }} else {{ 0 }}))? + 1)
             }}
             fn f(c: bool) -> u64 uses {{ Console }} {{ g(c).unwrap_or(7) }}\n{TWICE}"
        ),
        "1001 1002 3002 4001 1 5006 2 1001 1002 3002 4001 1 5000 2",
        704,
    );
    prints(
        &format!(
            "fn f(c: bool) -> u64 uses {{ Console }} {{
                 let a = mk(1); three(0, eat(take a, 0), if c {{ return 9; }} else {{ 1 }})
             }}\n{TWICE}"
        ),
        "1001 4001 1 1001 4001 1",
        911,
    );
    let taken = "put(take vec(i), len(vec(3)))";
    for (code, value) in [
        (
            format!("match {taken} {{ 4 => if i == 1 {{ continue; 5 }} else {{ i }}, _ => 9 }}"),
            5,
        ),
        (
            format!("{taken} + if i == 1 {{ continue; 5 }} else {{ i }}"),
            17,
        ),
        (
            format!("{taken} + if i == 2 {{ break; 5 }} else {{ i }}"),
            9,
        ),
    ] {
        frees(&format!("for i in 0..4 {{ s += {code}; }}"), value);
    }
}

#[test]
fn a_new_receiver_in_a_later_operand_is_dropped() {
    let lock = "struct Lock { held: Vec<u64> }
        impl Drop for Lock { fn drop(self) uses { Console } { Console.print(9); } }
        fn lock() -> Lock { new Lock { held: Vec.new() } }
        fn main() -> u64 uses { Console } { 1 + lock().held.len() }";
    prints(lock, "9", 1);
    let items = "struct H { v: Vec<u64>, n: u64 }
        impl H { fn plus(self, take v: Vec<u64>) -> u64 { self.n + v.len() } }
        struct O { f: H }
        fn mkh(n: u64) -> H { new H { v: vec(n), n: n } }";
    for (body, value) in [
        ("s = s + mkh(i).v.get(0);", 10),
        ("s = s + three(i, mkh(i).v.get(0), len(vec(i)));", 1110),
        (
            "let o = new O { f: mkh(1) }; s += mkh(i).plus(take vec(1)) + o.f.plus(take vec(i));",
            35,
        ),
    ] {
        gives(
            &format!(
                "{items}
                 fn work() -> u64 {{ let mut s = 0; for i in 0..5 {{ {body} }} s }}
                 fn main() -> u64 uses {{ Mem }} {{
                     let live = Mem.live_allocs(); let s = work(); s * 10 + Mem.live_allocs() - live
                 }}"
            ),
            value * 10,
        );
    }
}

#[test]
fn a_condition_frees_what_its_right_side_makes() {
    let has = "struct S { v: Vec<u64> }
        impl S {
            fn part(self, k: u64) -> Vec<u64> { self.v.slice(0, k) }
            fn has(self, w: Vec<u64>) -> bool { self.v.len() == w.len() }
        }";
    for (body, value) in [
        (
            "for i in 0..6 { if i % 2 == 0 && Str.split(\"a,b\", \",\").len() == 2 { s += 1; } }",
            3,
        ),
        (
            "while s < 9 && Str.split(\"a,b\", \",\").len() == 2 { s += 1; }",
            9,
        ),
        ("for i in 0..Str.split(\"a,b\", \",\").len() { s += 1; }", 2),
        (
            "for i in 0..6 { if i % 2 == 0 && vec(i).slice(0, 2).len() > 1 { s += 1; } }",
            3,
        ),
        (
            "for i in 0..6 { if i % 2 == 0 || vec(i).slice(0, 1).len() > 1 { s += 1; } }",
            3,
        ),
        (
            "for i in 0..5 { if i > 1 && vec(i).len() == 2 { s += 1; } if i > 1 || o.part(2).len() == 2 { s += 10; } }",
            53,
        ),
        (
            "for i in 0..5 { let b = i < 3 && o.has(o.part(4)) && len(o.part(i)) == i; if b { s += 1; } }",
            3,
        ),
        (
            "while s < 4 && o.part(s).len() < 3 { s += 1; } while len(o.part(s)) > 1 { s -= 1; }",
            1,
        ),
        (
            "for i in o.part(1).len()..o.part(3).len() { s += i; } for x in o.part(3) { s += x * 10; }",
            63,
        ),
        (
            "s = match 1 { let q if q == 1 && o.part(2).len() == 2 => 5, _ => 0 };",
            5,
        ),
    ] {
        gives(
            &format!(
                "{has}
                 fn work() -> u64 {{ let o = new S {{ v: [1, 2, 3, 4] }}; let mut s = 0; {body} s }}
                 fn main() -> u64 uses {{ Mem }} {{
                     let live = Mem.live_allocs(); let s = work(); s * 10 + Mem.live_allocs() - live
                 }}"
            ),
            value * 10,
        );
    }
}

#[test]
fn a_condition_moves_a_value_only_if_its_right_side_runs() {
    prints(
        &format!(
            "fn f(c: bool) -> u64 uses {{ Console }} {{
                 let r = mk(1); let b = c && eat(take r, 0) == 1; p(7); if b {{ 1 }} else {{ 0 }}
             }}\n{TWICE}"
        ),
        "1001 4001 1 5007 1001 5007 1",
        100,
    );
    prints(
        &format!(
            "fn f(c: bool) -> u64 uses {{ Console }} {{
                 let r = mk(2); if c || look(mk(3), 0) == 3 || eat(take r, 0) == 2 {{ p(8); }} 3
             }}\n{TWICE}"
        ),
        "1002 5008 2 1002 1003 3003 3 5008 2",
        303,
    );
    body_prints(
        "let mut i = 4; while i < 6 && look(mk(i), 0) > 1 { p(9); i += 1; }
         for k in 0..(if look(mk(7), 0) > 1 { 2 } else { 3 }) { p(k); } i",
        "1004 3004 4 5009 1005 3005 5 5009 1007 3007 7 5000 5001",
        6,
    );
}

#[test]
fn a_value_that_a_condition_took_is_dropped_once_when_its_right_side_leaves() {
    for (code, value) in [
        (
            "let b = eat(take r, 0) == 1 && if c { return 7; } else { true }; if b { 8 } else { 9 }",
            708,
        ),
        (
            "let b = eat(take r, 0) == 2 || if c { return 7; } else { true }; if b { 8 } else { 9 }",
            708,
        ),
        (
            "if eat(take r, 0) == 1 && (if c { return 7; } else { true }) { 8 } else { 9 }",
            708,
        ),
        (
            "if r.id == 1 { let b = eat(take r, 0) == 1 && if c { return 7; } else { true }; if b { return 8; } } 9",
            708,
        ),
        (
            "let b = eat(take r, 0) == 1 && true && if c { return 7; } else { true }; if b { 8 } else { 9 }",
            708,
        ),
    ] {
        for code in [
            format!("let r = mk(1); {code}"),
            code.replace("r.id", "1").replace("take r", "take mk(1)"),
        ] {
            let f = format!("fn f(c: bool) -> u64 uses {{ Console }} {{ {code} }}\n{TWICE}");
            prints(&f, "1001 4001 1 1001 4001 1", value);
        }
    }
    for f in [
        "let b = put(take v, 0) == 2 && if c { return 9; } else { true }; if b { 1 } else { 0 }",
        "if v.len() == 2 {
             let b = put(take v, 0) == 2 && if c { return 9; } else { true }; if b { return 1; }
         } 0",
    ] {
        gives(
            &format!(
                "fn f(c: bool) -> u64 {{ let v = vec(7); {f} }}\nfn main() -> u64 {{ f(true) * 10 + f(false) }}"
            ),
            91,
        );
    }
    for op in ["== 1 &&", "== 2 ||"] {
        let tried = format!(
            "fn g(c: bool) -> Result<u64, u64> uses {{ Console }} {{
                 let r = mk(1); let b = eat(take r, 0) {op} check(if c {{ 9 }} else {{ 1 }})? == 1;
                 Ok(if b {{ 8 }} else {{ 6 }})
             }}
             fn f(c: bool) -> u64 uses {{ Console }} {{ g(c).unwrap_or(7) }}\n{TWICE}"
        );
        prints(&tried, "1001 4001 1 1001 4001 1", 708);
        let failed = format!(
            "fn main() -> u64 uses {{ Console }} fails {{ Bad }} {{
                 let r = mk(1); let c = r.id == 1;
                 let b = eat(take r, 0) {op} if c {{ fail Bad; true }} else {{ true }};
                 if b {{ 8 }} else {{ 9 }}
             }}"
        );
        fails(&failed, "1001 4001 1");
    }
    for (code, lines, value) in [
        (
            "let b = eat(take r, 0) == i && if i == 1 { continue; true } else { true };",
            "1000 4000 0 1001 4001 1 1002 4002 2",
            2,
        ),
        (
            "let b = eat(take r, 0) != i || if i == 1 { continue; true } else { true };",
            "1000 4000 0 1001 4001 1 1002 4002 2",
            2,
        ),
        (
            "let b = eat(take r, 0) == i && if i == 1 { break; true } else { true };",
            "1000 4000 0 1001 4001 1",
            1,
        ),
        (
            "let b = eat(take r, 0) != i || if i == 1 { break; true } else { true };",
            "1000 4000 0 1001 4001 1",
            1,
        ),
    ] {
        body_prints(
            &format!(
                "let mut s = 0; for i in 0..3 {{ let r = mk(i); {code} if b {{ s += 1; }} }} s"
            ),
            lines,
            value,
        );
        let code = code.replace("eat(take r, 0)", "put(take v, i)");
        let code = code
            .replace("== i &&", "== i + 2 &&")
            .replace("!= i ||", "!= i + 2 ||");
        frees(
            &format!("for i in 0..3 {{ let v = vec(i); {code} if b {{ s += 1; }} }}"),
            value,
        );
    }
}

#[test]
fn a_new_value_can_be_changed_before_it_is_dropped() {
    let items = "struct Buf { v: Vec<u64> }
        impl Buf {
            fn put(mut self, x: u64) -> u64 { self.v.push(x); self.v.len() }
            fn next(mut self, x: u64) -> Buf { self.v.push(x); new Buf { v: [x, self.v.len()] } }
        }
        fn buf() -> Buf { new Buf { v: Vec.new() } }
        fn renew(mut v: Vec<u64>, k: u64) -> u64 { v.push(k); v.len() * 10 + v[v.len() - 1] }
        fn fill(mut b: Buf, k: u64) -> u64 { b.put(k) * 10 + k }
        struct Q { id: u64 }
        impl Drop for Q { fn drop(self) uses { Console } { Console.print(self.id); } }
        impl Q {
            fn set(mut self, n: u64) -> u64 { self.id = n; self.id }
            fn next(mut self, n: u64) -> Q { self.id = n; new Q { id: n + 1 } }
        }
        fn mkq(n: u64) -> Q uses { Console } { Console.print(1000 + n); new Q { id: n } }
        fn rename(mut q: Q, n: u64) -> u64 { q.id = n; n }";
    for (code, value) in [
        ("buf().put(3)", 1),
        ("buf().next(5).put(6)", 3),
        ("renew(mut vec(1), 7)", 37),
        ("fill(mut buf(), 7)", 17),
        (
            "buf().put(3) + renew(mut vec(1), 7) * 10 + buf().put(4)",
            372,
        ),
    ] {
        gives(
            &format!(
                "{items}
                 fn work() -> u64 {{ {code} }}
                 fn main() -> u64 uses {{ Mem }} {{
                     let live = Mem.live_allocs(); let s = work(); s * 10 + Mem.live_allocs() - live
                 }}"
            ),
            value * 10,
        );
    }
    for (code, value) in [
        ("buf().put(if c { return 7; } else { 3 })", 701),
        ("buf().next(5).put(if c { return 7; } else { 3 })", 703),
        ("buf().next(if c { return 7; } else { 3 }).put(5)", 703),
        ("renew(mut vec(1), if c { return 7; } else { 3 })", 733),
        ("fill(mut buf(), if c { return 7; } else { 3 })", 713),
    ] {
        gives(
            &format!(
                "{items}
                 fn f(c: bool) -> u64 {{ {code} }}
                 fn work() -> u64 {{ f(true) * 100 + f(false) }}
                 fn main() -> u64 uses {{ Mem }} {{
                     let live = Mem.live_allocs(); let s = work(); s * 10 + Mem.live_allocs() - live
                 }}"
            ),
            value * 10,
        );
    }
    for (code, lines, value) in [
        (
            "mkq(1).set(if c { return 7; } else { 5 })",
            "1001 1 1001 5",
            705,
        ),
        (
            "mkq(1).next(4).set(if c { return 7; } else { 8 })",
            "1001 5 4 1001 8 4",
            708,
        ),
        (
            "rename(mut mkq(1), if c { return 7; } else { 6 })",
            "1001 1 1001 6",
            706,
        ),
        (
            "rename(mut new Q { id: 1 }, if c { return 7; } else { 6 })",
            "1 6",
            706,
        ),
    ] {
        let f = format!("{items}\nfn f(c: bool) -> u64 uses {{ Console }} {{ {code} }}\n{TWICE}");
        prints(&f, lines, value);
    }
}

#[test]
fn a_jump_drops_a_value_that_only_a_later_header_takes() {
    for (code, taken, value) in [
        (
            "for i in eat(take t, 0)..mk(2).id { p(i); } 5",
            "4001 1 1002 2 5001",
            705,
        ),
        (
            "for i in 0..[eat(take t, 0), 2].len() { p(i); } 5",
            "4001 1 5000 5001",
            705,
        ),
        ("for i in 0..eat(take t, 0) { p(i); } 5", "4001 1 5000", 705),
        (
            "for x in vec(eat(take t, 0)) { p(x); } 5",
            "4001 1 5001 5002",
            705,
        ),
        ("while eat(take t, 0) == 1 { return 5; } 6", "4001 1", 705),
        ("if eat(take t, 0) == 1 { p(1); } 5", "4001 1 5001", 705),
        (
            "let x = if eat(take t, 0) == 1 { 5 } else { 6 }; x",
            "4001 1",
            705,
        ),
        (
            "(if eat(take t, 0) == 1 { 5 } else { 6 }) + 1",
            "4001 1",
            706,
        ),
        ("match eat(take t, 0) { 1 => 5, _ => 6 }", "4001 1", 705),
        (
            "let x = match eat(take t, 0) { 1 => p(5), _ => 6 }; x",
            "4001 1 5005",
            705,
        ),
    ] {
        let f = format!(
            "fn f(c: bool) -> u64 uses {{ Console }} {{ let t = mk(1); if c {{ return 7; }} {code} }}\n{TWICE}"
        );
        prints(&f, &format!("1001 1 1001 {taken}"), value);
    }
    for (exit, rest, value) in [("break", "", 2), ("continue", " 1002 4002 2", 4)] {
        for header in [
            "for i in 0..[eat(take t, 0), 2].len() { s += 1; }",
            "for i in eat(take t, 0)..j + 2 { s += 1; }",
            "for x in vec(eat(take t, 0)) { s += 1; }",
            "if eat(take t, 0) == j { s += 2; }",
            "s += match eat(take t, 0) { 9 => 0, _ => 2 };",
        ] {
            body_prints(
                &format!(
                    "let mut s = 0;
                     for j in 0..3 {{ let t = mk(j); if j == 1 {{ {exit}; }} {header} }} s"
                ),
                &format!("1000 4000 0 1001 1{rest}"),
                value,
            );
        }
    }
}

#[test]
fn a_function_with_the_name_of_a_destructor_only_reads_its_argument() {
    prints(
        "struct H { v: Vec<u64> }
         impl H { fn drop(self, k: u64) -> u64 { self.v.len() + k } }
         struct F { id: u64, v: Vec<u64> }
         impl Drop for F { fn drop(self) uses { Console } { Console.print(self.id); } }
         fn mkh(n: u64) -> H { let mut v: Vec<u64> = []; v.push(n); new H { v: v } }
         fn my__drop(h: H, w: H) -> u64 { h.v.len() + w.v.len() }
         fn len__drop(n: u64) -> u64 { n }
         fn main() -> u64 uses { Mem, Console } {
             let before = Mem.live_allocs(); let mut s: u64 = 0;
             for i in 0..100 {
                 let h = mkh(i); let w = mkh(i);
                 s += h.drop(1) + my__drop(h, w) + len__drop(mkh(1).v.len());
             }
             if s > 0 { let f = new F { id: 5, v: [1, 2] }; s += f.v.len(); }
             (Mem.live_allocs() - before) * 100000 + s
         }",
        "5",
        502,
    );
}

/// Each value is `Mem.live_allocs()` with a factor, and a sum. The channel is used once more at the
/// end, because its last use would free it before the count.
#[test]
fn an_arena_drops_what_a_channel_gives() {
    for (items, value) in [
        (
            "fn main() -> u64 uses { Task, Mem } {
                 let ch = Channel<Vec<u64>>.new(); let before = Mem.live_allocs(); let mut s: u64 = 0;
                 for i in 0..200 { let v = vec(i); ch.send(take v); arena { let got = ch.recv(); s += got.len(); } }
                 let n = Mem.live_allocs() + 7 - before; ch.send(vec(1)); n * 1000 + s
             }",
            7400,
        ),
        // Every second vector is made in the arena.
        (
            "fn main() -> u64 uses { Task, Mem } {
                 let ch = Channel<Vec<u64>>.new(); let before = Mem.live_allocs(); let mut s: u64 = 0;
                 for i in 0..200 {
                     ch.send(vec(i));
                     arena {
                         let got = if i % 2 == 0 { ch.recv() } else { vec(i) };
                         s += got.len();
                         if i % 2 == 1 { let r = ch.recv(); s += r[1]; }
                     }
                 }
                 let n = Mem.live_allocs() + 7 - before; ch.send(vec(1)); n * 100000 + s
             }",
            710500,
        ),
        (
            "fn f(n: u64) -> u64 uses { Task, Mem } {
                 let ch = Channel<Vec<u64>>.new();
                 for i in 0..n {
                     ch.send(vec(i));
                     arena {
                         let got = ch.recv(); let own = vec(i);
                         if got[0] == 5 { continue; }
                         if own[0] == 8 { break; }
                         if n == 4 && got[0] == 3 { return 1; }
                     }
                 }
                 7
             }
             fn main() -> u64 uses { Task, Mem } {
                 let before = Mem.live_allocs(); let a = f(4); let b = f(20); let c = f(8);
                 Mem.live_allocs() * 1000 + a + b + c - before * 1000
             }",
            15,
        ),
        (
            "struct H { v: Vec<u64>, n: u64 }
             fn main() -> u64 uses { Task, Mem } {
                 let before = Mem.live_allocs(); let mut s: u64 = 0;
                 for i in 0..50 {
                     arena {
                         let a = vec(i);
                         arena {
                             let c = Channel<u64>.new(); c.send(a[1]); s += c.recv();
                             let h = new H { v: vec(i), n: 1 }; s += h.v.len();
                         }
                         let m = Map<u64, u64>.new(); s += m.len() + a.len();
                     }
                 }
                 (Mem.live_allocs() - before) * 100000 + s
             }",
            1475,
        ),
    ] {
        gives(items, value);
    }
}

#[test]
fn a_handle_drops_each_value_of_its_body_once() {
    let ask = "effect Ask { fn get() -> u64; }";
    for (code, lines, value) in [
        (
            "let t = mk(1); let r = handle three(0, eat(take t, 0), if c { return 9; } else { Ask.get() }) with Ask { get() => 2, }; r",
            "1001 4001 1 1001 4001 1",
            912,
        ),
        (
            "handle three(0, eat(take mk(1), 0), if c { return 9; } else { Ask.get() }) with Ask { get() => 2, }",
            "1001 4001 1 1001 4001 1",
            912,
        ),
        (
            "handle mk(5).id + Ask.get() with Ask { get() => 1, }",
            "1005 5 1005 5",
            606,
        ),
        (
            "let r = handle look(mk(5), Ask.get()) with Ask { get() => 1, }; p(r)",
            "1005 3005 5 5006 1005 3005 5 5006",
            606,
        ),
    ] {
        let f = format!("{ask}\nfn f(c: bool) -> u64 uses {{ Console }} {{ {code} }}\n{TWICE}");
        prints(&f, lines, value);
    }
}

#[test]
fn a_value_that_a_nested_block_moves_on_some_paths_is_dropped_once() {
    for (code, jump, rest, value) in [
        (
            "while eat(take t, look(mk(2), 0)) == 3 { break; } 6",
            "1002 3002 4001 1 2",
            "1002 3002 4001 1 2",
            606,
        ),
        (
            "let k = t.id; while eat(take t, [2, k].len()) != 4 { break; } 6",
            "4001 1",
            "4001 1",
            606,
        ),
        (
            "while eat(take t, 1) == 2 && (if c { return 9; } else { true }) { break; } 6",
            "4001 1",
            "4001 1",
            906,
        ),
        (
            "let k = if c { 1 } else { 2 };
             while k < 3 { let x = eat(take t, 0); if x == k { break; } return 2; } 6",
            "4001 1",
            "4001 1",
            602,
        ),
        (
            "if t.id == 1 { for i in (if c { return 3; } else { 0 })..eat(take t, 1) { p(i); } } 5",
            "1",
            "4001 1 5000 5001",
            305,
        ),
        (
            "if t.id == 1 { for i in (if c { return 3; } else { mk(2).id })..eat(take t, 2) { p(i); } } 5",
            "1",
            "1002 2 4001 1 5002",
            305,
        ),
        (
            "arena { if c { return 3; } let x = eat(take t, 1); } 6",
            "1",
            "4001 1",
            306,
        ),
        (
            "let mut a = [1, 2, 3];
             if t.id == 1 { a[if c { return 3; } else { 0 }] = eat(take t, 1); } a[0] + 4",
            "1",
            "4001 1",
            306,
        ),
        (
            "while true { let x = (if c { break; 0 } else { 1 }) + eat(take t, 1); return x; } 6",
            "1",
            "4001 1",
            603,
        ),
        (
            "while true { let x = eat(take t, if c { break; 0 } else { 1 }); return x; } 6",
            "1",
            "4001 1",
            602,
        ),
        (
            "while true { let x = (if c { break; 0 } else { 1 }) + eat(take t, 1); break; } 6",
            "1",
            "4001 1",
            606,
        ),
        (
            "while true { return eat(take t, 1) + (if c { break; 0 } else { 1 }); } 6",
            "4001 1",
            "4001 1",
            603,
        ),
        (
            "for i in [1, 2] { return (if c { break; 0 } else { 1 }); } 6",
            "1",
            "1",
            601,
        ),
    ] {
        let f =
            format!("fn f(c: bool) -> u64 uses {{ Console }} {{ let t = mk(1); {code} }}\n{TWICE}");
        prints(&f, &format!("1001 {jump} 1001 {rest}"), value);
    }
}

/// The owners of a block live until the block has its value, and a new value in an argument lives
/// until the end of its statement.
#[test]
fn the_memory_counter_shows_which_owners_are_live() {
    for (code, value) in [
        ("let v = vec(1); Mem.live_allocs() - live", 1),
        ("let v = [1, 2]; Mem.live_allocs() - live", 1),
        ("len(vec(1)); Mem.live_allocs() - live", 0),
        ("len([1, 2]); Mem.live_allocs() - live", 0),
        (
            "let n = len([1, 2]); let x = Mem.live_allocs() - live; x * 10 + n",
            2,
        ),
        (
            "let n = p([1, 2].len()); let x = Mem.live_allocs() - live; x * 10 + n",
            2,
        ),
    ] {
        let main = "fn main() -> u64 uses { Console, Mem }";
        gives(
            &format!("{main} {{ let live = Mem.live_allocs(); {code} }}"),
            value,
        );
    }
}
