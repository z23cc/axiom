//! A struct or an enum arrives whole from a channel and in a spawned task, on every engine.
use crate::engines;
use crate::support;
use engines::{ENGINES, refused, runs};
use support::cli;

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

const TYPES: &str = r#"
enum Num { Some { n: u64 }, Nil }
enum Unit { X, Y, Z }
enum Any { S { s: str }, F { f: f64 }, I { i: i64 }, B { b: bool }, N }
enum List { V { v: Vec<u64> }, E }
enum Opt<T> { Some { val: T }, None }
enum Res<T, E> { Ok { val: T }, Err { err: E } }
enum Conn { Open { n: u64 }, Closed { c: str } }
struct P { n: u64, b: bool, s: str, f: f64, i: i64, last: u64 }
struct W { v: Vec<u64>, k: u64 }
struct Mixed { a: u64, e: Num, u: Unit, b: u64 }
struct Lists { c: Channel<List> }
struct Hub { nums: Channel<Num>, ps: Channel<P> }
enum Wide { A { p: P }, B { w: W }, C { e: Num }, D }
fn p(n: u64) -> P { new P { n: n, b: true, s: "abc", f: 2.5, i: -4, last: 6 } }
fn of_p(p: P) -> u64 {
    if p.b && p.f == 2.5 && p.i == -4 { p.n * 100 + Str.len(p.s) * 10 + p.last } else { 0 }
}
fn of_num(e: Num) -> u64 { match e { Num.Some as q => q.n, Num.Nil => 3 } }
fn of_unit(e: Unit) -> u64 { match e { Unit.X => 1, Unit.Y => 2, Unit.Z => 3 } }
fn of_list(e: List) -> u64 { match e { List.V as q => q.v.wrapping_sum(), List.E => 3 } }
fn list(n: u64) -> List { new List.V { v: [n, 1] } }
fn of_mixed(m: Mixed) -> u64 { m.a * 1000 + of_num(m.e) * 100 + of_unit(m.u) * 10 + m.b }
fn mixed() -> Mixed { new Mixed { a: 1, e: new Num.Some { n: 5 }, u: Unit.Z, b: 2 } }
fn of_any(e: Any) -> u64 {
    match e {
        Any.S as q => Str.len(q.s),
        Any.F as q => if q.f == 2.5 { 5 } else { 0 },
        Any.I as q => if q.i == -3 { 6 } else { 0 },
        Any.B as q => if q.b { 7 } else { 0 },
        Any.N => 8
    }
}
fn of_wide(e: Wide) -> u64 {
    match e { Wide.A as q => of_p(q.p), Wide.B as q => q.w.v.wrapping_sum() + q.w.k, Wide.C as q => of_num(q.e), Wide.D => 9 }
}
fn conn(n: u64) -> Conn<Open> | Conn<Closed> {
    if n > 0 { return new Conn.Open { n: n }; }
    return new Conn.Closed { c: "abc" };
}
fn of_conn(e: Conn<Open> | Conn<Closed>) -> u64 {
    match e { Conn.Open as q => q.n, Conn.Closed as q => Str.len(q.c) }
}
fn put(c: Channel<Num>, n: u64) uses { Task } { c.send(new Num.Some { n: n }); }
fn get(c: Channel<Num>) -> Num uses { Task } { c.recv() }
fn put_p(h: Hub, n: u64) uses { Task } { h.ps.send(p(n)); }
"#;

/// Checks that a `main` with each body returns the value.
fn all_give(cases: &[(&str, u64)]) {
    let bodies: String = (cases.iter().enumerate())
        .map(|(nth, (body, _))| {
            let effects = if body.contains("Mem.") {
                "Task, Mem"
            } else {
                "Task"
            };
            format!("fn case_{nth}() -> u64 uses {{ {effects} }} {{ {body} }}\n")
        })
        .collect();
    let checks: String = (cases.iter().enumerate())
        .map(|(nth, (_, value))| {
            format!("if case_{nth}() == {value} {{ ok = ok + 1; }} else {{ return {nth}000; }}\n")
        })
        .collect();
    let effects = if bodies.contains("Mem.") {
        "Task, Mem"
    } else {
        "Task"
    };
    let source = format!(
        "module m\n{TYPES}{bodies}fn main() -> u64 uses {{ {effects} }} {{ let mut ok = 0; {checks} ok }}"
    );
    let ok = cases.len().to_string();
    runs(&source, ENGINES, &ok);
    runs(&source, &[LLVM], &ok);
}

#[test]
fn a_channel_carries_an_enum() {
    all_give(&[
        ("let c = Channel<Num>.new(); c.send(new Num.Some { n: 5 }); match c.recv() { Num.Some as q => q.n, Num.Nil => 3 }", 5),
        ("let c = Channel<Num>.new(); c.send(new Num.Some { n: 5 }); let r = c.recv(); match r { Num.Some as q => q.n, Num.Nil => 3 }", 5),
        ("let c = Channel<Num>.new(); put(c, 7); c.send(Num.Nil); put(c, 8);
          of_num(get(c)) * 100 + of_num(get(c)) * 10 + of_num(get(c))", 738),
        ("let c = Channel<Unit>.new(); c.send(Unit.Z); c.send(Unit.X); of_unit(c.recv()) * 10 + of_unit(c.recv())", 31),
        ("let c = Channel<Any>.new(); c.send(new Any.S { s: \"abcd\" }); c.send(new Any.F { f: 2.5 }); c.send(new Any.I { i: -3 });
          c.send(new Any.B { b: true }); c.send(Any.N); let mut all = 0; for i in 0..5 { all = all * 10 + of_any(c.recv()); } all", 45678),
        ("let c = Channel<Opt<u64>>.new(); c.send(new Opt<u64>.Some { val: 6 }); c.send(Opt<u64>.None);
          let a = match c.recv() { Opt<u64>.Some as q => q.val, Opt<u64>.None => 1 };
          let b = match c.recv() { Opt<u64>.Some as q => q.val, Opt<u64>.None => 1 }; a * 10 + b", 61),
        ("let c = Channel<Res<u64, str>>.new(); c.send(new Res<u64, str>.Err { err: \"abc\" });
          match c.recv() { Res<u64, str>.Ok as q => q.val, Res<u64, str>.Err as q => Str.len(q.err) }", 3),
        ("let c = Channel<Num>.new(); let k = 2; c.send(if k == 2 { new Num.Some { n: 5 } } else { Num.Nil });
          c.send(match k { 1 => Num.Nil, _ => new Num.Some { n: 7 } }); of_num(c.recv()) * 10 + of_num(c.recv())", 57),
        ("let c = Channel<Num>.new(); let e = new Num.Some { n: 5 }; c.send(e); c.send(e);
          of_num(c.recv()) + of_num(c.recv()) + of_num(e)", 15),
    ]);
}

#[test]
fn structs_and_enums_nest_in_a_message() {
    all_give(&[
        ("let c = Channel<Mixed>.new(); c.send(mixed()); let m = c.recv(); of_mixed(m)", 1532),
        ("let c = Channel<Wide>.new(); c.send(new Wide.A { p: p(4) }); c.send(new Wide.B { w: new W { v: [1, 2], k: 4 } });
          c.send(new Wide.C { e: new Num.Some { n: 8 } }); c.send(Wide.D);
          let mut all = 0; for i in 0..4 { all = all * 10 + of_wide(c.recv()); } all", 436789),
    ]);
}

/// The compiler names its own types with a character that no name in a program can have.
#[test]
fn a_message_can_have_any_name() {
    for (types, body, value) in [
        (
            "struct Ctx { a: u64, b: u64 }",
            "let c = Channel<Ctx>.new(); c.send(new Ctx { a: 3, b: 4 }); let r = c.recv(); r.a * 10 + r.b",
            "34",
        ),
        (
            "enum Ctx { A { n: u64 }, B }",
            "let c = Channel<Ctx>.new(); c.send(new Ctx.A { n: 5 }); match c.recv() { Ctx.A as q => q.n, Ctx.B => 1 }",
            "5",
        ),
        (
            "struct Ctx { a: u64, b: u64 } struct W { c: Ctx, k: u64 }",
            "let c = Channel<W>.new(); c.send(new W { c: new Ctx { a: 3, b: 4 }, k: 5 }); let r = c.recv(); r.c.a * 100 + r.c.b * 10 + r.k",
            "345",
        ),
        (
            "struct Ctx { a: u64, b: u64 }",
            "let c = Channel<u64>.new(); let x = new Ctx { a: 3, b: 4 }; let y = 5; spawn { c.send(x.a * 100 + x.b * 10 + y); } c.recv()",
            "345",
        ),
    ] {
        let source = format!("module m\n{types}\nfn main() -> u64 uses {{ Task }} {{ {body} }}");
        runs(&source, ENGINES, value);
        runs(&source, &[LLVM], value);
    }
}

/// Only a `let` could receive a struct, and only from a variable.
#[test]
fn a_message_is_received_in_every_place() {
    all_give(&[
        ("let c = Channel<P>.new(); c.send(p(5)); of_p(c.recv())", 536),
        ("let c = Channel<P>.new(); c.send(p(5)); c.recv().last", 6),
        ("let c = Channel<P>.new(); let k = 1; match k { 1 => c.send(p(5)), _ => c.send(p(7)) }; let r = c.recv(); of_p(r)", 536),
        ("let h = new Hub { nums: Channel<Num>.new(), ps: Channel<P>.new() }; put_p(h, 5); h.nums.send(new Num.Some { n: 4 });
          let r = h.ps.recv(); of_p(r) * 10 + of_num(h.nums.recv())", 5364),
        ("let c = Channel<Num>.new(); let g = |x| c.send(new Num.Some { n: x }); g(4); of_num(c.recv())", 4),
    ]);
}

#[test]
fn a_message_that_owns_memory_has_one_owner() {
    // Vectors that are made after a transfer must not share the memory of the message.
    all_give(&[
        ("let c = Channel<List>.new(); let e = list(6); c.send(take e); let z = [9, 9]; of_list(c.recv())", 7),
        ("let c = Channel<List>.new(); for i in 0..4 { let v = [i, 1]; c.send(new List.V { v: v }); }
          let mut all = 0; for i in 0..4 { let r = c.recv(); let z = [9, 9]; all = all * 10 + of_list(r); } all", 1234),
        ("let c = Channel<List>.new(); c.send(list(1)); c.send(list(2)); c.send(list(3)); c.recv(); let z = [9, 9]; of_list(c.recv())", 3),
        ("let c = Channel<List>.new(); let e = list(6); if c.len() == 0 { c.send(take e); } of_list(c.recv())", 7),
        ("let c = Channel<W>.new(); c.send(new W { v: [1, 2], k: 4 }); c.recv().k", 4),
        ("let h = new Lists { c: Channel<List>.new() }; let e = list(6); h.c.send(take e); h.c.send(list(7)); let z = [9, 9];
          of_list(h.c.recv()) * 10 + of_list(h.c.recv())", 78),
        ("let c = Channel<List>.new(); c.send(list(6)); let v = match c.recv() { List.V as q => q.v, List.E => [0] };
          let z = [9, 9]; v.wrapping_sum()", 7),
        ("let before = Mem.live_allocs();
          if true { let c = Channel<List>.new();
          for i in 0..100 { c.send(list(i)); of_list(c.recv()); c.send(list(i)); c.recv(); } }
          Mem.live_allocs() - before", 0),
    ]);
}

#[test]
fn a_received_value_is_dropped_once() {
    let source = "module m
        struct G { id: u64 }
        impl Drop for G { fn drop(self) uses { Console } { Console.print(self.id); } }
        enum E { A { g: G }, B }
        fn main() -> u64 uses { Console, Task } {
            let c = Channel<E>.new(); for i in 0..3 { c.send(new E.A { g: new G { id: i + 10 } }); }
            c.recv(); let r = c.recv(); match c.recv() { E.A as q => q.g.id, E.B => 1 }
        }";
    for args in ENGINES.iter().copied().chain([LLVM]) {
        let (out, _) = cli(source, args, 0);
        let lines = out.lines().map(str::trim);
        let drops: Vec<&str> = lines
            .filter(|line| matches!(*line, "10" | "11" | "12"))
            .collect();
        assert_eq!(drops, ["10", "12", "11"], "{args:?}\n{out}");
    }
}

#[test]
fn a_task_sends_and_captures_enums() {
    all_give(&[
        (
            "let c = Channel<List>.new(); spawn { for i in 0..5 { c.send(list(i)); } }
          let mut all = 0; for i in 0..5 { all = all * 10 + of_list(c.recv()); } all",
            12345,
        ),
        (
            "let c = Channel<List>.new(); let e = list(6); spawn { c.send(take e); } let z = [9, 9]; of_list(c.recv())",
            7,
        ),
        (
            "let c = Channel<Num>.new(); let e = new Num.Some { n: 6 }; spawn { c.send(e); } of_num(c.recv())",
            6,
        ),
        (
            "let c = Channel<u64>.new(); let e = Unit.Z; spawn { c.send(of_unit(e)); } c.recv()",
            3,
        ),
        (
            "let c = Channel<u64>.new(); let m = mixed(); spawn { c.send(of_mixed(m)); } c.recv()",
            1532,
        ),
        (
            "let c = Channel<u64>.new(); let e = conn(5); let f = conn(0);
          spawn { c.send(of_conn(e) * 10 + of_conn(f)); } c.recv()",
            53,
        ),
    ]);
}

#[test]
fn many_tasks_send_enums_at_once() {
    let source = format!(
        "module m\n{TYPES}fn main() -> u64 uses {{ Task }} {{
            let c = Channel<List>.new();
            for t in 0..4 {{ spawn {{ for i in 0..5000 {{ c.send(new List.V {{ v: [i, t] }}); }} }} }}
            let mut sum = 0; for i in 0..20000 {{ sum += of_list(c.recv()); }} sum
        }}"
    );
    // The interpreter has not enough steps.
    runs(&source, &ENGINES[1..], "50020000");
    runs(&source, &[LLVM], "50020000");
}

/// Two owners would free the message twice.
#[test]
fn a_message_that_owns_memory_needs_take() {
    let program = |body: &str| {
        format!(
            "module m\nstruct H {{ c: Channel<Vec<u64>> }}
             fn main() -> u64 uses {{ Task }} {{ let h = new H {{ c: Channel<Vec<u64>>.new() }}; {body} }}"
        )
    };
    let field = refused(
        &program("let v = [1, 2]; h.c.send(v); h.c.recv().wrapping_sum()"),
        "CONCURRENT_SEND_REQUIRES_TAKE",
    );
    assert!(field.contains("h.c.send(take v)"), "{field}");
    refused(
        &program("let v = [1, 2]; h.c.send(take v); v.wrapping_sum()"),
        "AFFINE_USE_AFTER_MOVE",
    );
    refused(
        &program(
            "let c = Channel<Channel<u64>>.new(); let d = Channel<u64>.new(); d.send(7); c.send(d); c.recv().recv()",
        ),
        "CONCURRENT_SEND_REQUIRES_TAKE",
    );
}

#[test]
fn a_channel_refuses_what_it_cannot_carry() {
    let union = "module m\nenum R { A { n: u64 }, B }\nenum U { X, Y }
        fn main() -> u64 uses { Task } { let c = Channel<R | U>.new(); c.send(new R.A { n: 5 }); c.recv(); 1 }";
    for args in &ENGINES[1..] {
        let (_, err) = cli(union, args, 1);
        assert!(
            err.contains("cannot go through a `Channel<R | U>`"),
            "{err}"
        );
    }
}

#[test]
fn a_channel_carries_all_variant_fields() {
    let two = "module m\nenum R { A { a: u64, b: u64 }, B }
        fn main() -> u64 uses { Task } { let c = Channel<R>.new(); c.send(new R.A { a: 1, b: 2 });
            match c.recv() { R.A as q => q.a * 10 + q.b, R.B => 0 } }";
    runs(two, engines::ALL, "12");
}
