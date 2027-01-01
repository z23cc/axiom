//! `arena { ... }` frees what was allocated in it. A program that could use such memory later is
//! refused, and every other program has the same value on every engine.
use crate::engines;
use engines::{ENGINES, refused, runs};

const LLVM: &[&str] = &["build", "--target", "native", "-o", "./prog", "--run"];

/// `junk()` writes over the memory that the last arena freed.
const JUNK: &str =
    "fn junk() { arena { for i in 0..40 { let s = f\"{99999}{i}\"; let v = [i, 9, 9, 9]; } } }\n";

fn program(items: &str, body: &str) -> String {
    let mut caps = Vec::new();
    if items.contains("table T") {
        caps.push("T");
    } else if items.contains("extern fn") {
        caps.push("Ffi");
    }
    if [items, body].iter().any(|s| {
        ["Channel", "spawn", "uses { Task }"]
            .iter()
            .any(|p| s.contains(p))
    }) {
        caps.push("Task");
    }
    let uses = if caps.is_empty() {
        String::new()
    } else {
        format!("uses {{ {} }} ", caps.join(", "))
    };
    format!("module m\n{items}\nfn main() -> u64 {uses}{{ {body} }}")
}

/// Checks that each program, by its items and the body of `main`, has only this error, and that
/// the report has the text.
fn all_escape(cases: &[(&str, &str, &str)]) {
    for (items, body, text) in cases {
        let source = program(items, body);
        let out = refused(&source, "ARENA_ESCAPE_VIOLATION");
        assert!(out.contains(text), "{text}: {source}\n{out}");
        assert_eq!(out.matches("✗ [").count(), 1, "{source}\n{out}");
    }
}

/// In one program, checks that each body, which can call the functions `fns`, has the value.
fn all_give(fns: &str, cases: &[(&str, u64)]) {
    let bodies: String = (cases.iter().enumerate())
        .map(|(nth, (body, _))| format!("fn case_{nth}() -> u64 uses {{ Task }} {{ {body} }}\n"))
        .collect();
    let checks: String = (cases.iter().enumerate())
        .map(|(nth, (_, value))| {
            format!("if case_{nth}() == {value} {{ ok += 1; }} else {{ return {nth}000; }}\n")
        })
        .collect();
    let items = format!("{JUNK}{fns}{bodies}");
    let source = program(&items, &format!("let mut ok = 0; {checks} ok"));
    let ok = cases.len().to_string();
    runs(&source, ENGINES, &ok);
    runs(&source, &[LLVM], &ok);
}

#[test]
fn arena_memory_cannot_be_kept_in_an_older_value() {
    let p = "struct P { s: str, n: u64 }";
    let e = "enum E { A { s: str }, B }";
    all_escape(&[
        (
            "",
            "let mut s = \"1\"; arena { s = f\"{6}\"; } s.parse_u64().unwrap_or(0)",
            "3:47: main — cannot assign arena-scoped value (str) to outer variable 's'",
        ),
        (
            "",
            "let mut s = \"1\"; arena { let t = \"a5b\".slice(1, 2); s = t; } s.parse_u64().unwrap_or(0)",
            "outer variable 's'",
        ),
        (
            "",
            "let mut v = [1]; arena { v = [5, 6]; } v.wrapping_sum()",
            "outer variable 'v'",
        ),
        // An arena is an outer place for the arenas in it.
        (
            "",
            "let mut n = 0; arena { let mut s = \"\"; arena { s = f\"{6}\"; } n = s.parse_u64().unwrap_or(0); } n",
            "outer variable 's'",
        ),
        (
            p,
            "let mut p = new P { s: \"1\", n: 1 }; arena { p = new P { s: f\"{6}\", n: 2 }; } p.n",
            "outer variable 'p'",
        ),
        (
            e,
            "let mut e: E = E.B; arena { e = new E.A { s: f\"{6}\" }; } 1",
            "outer variable 'e'",
        ),
        (
            p,
            "let mut p = new P { s: \"1\", n: 1 }; arena { p.s = f\"{6}\"; } p.n",
            "cannot store arena-scoped value (str) in 'p'",
        ),
        (
            "",
            "let mut v = [\"1\"]; arena { v[0] = f\"{6}\"; } v.len()",
            "in 'v'",
        ),
        (
            "",
            "let mut v: Vec<str> = []; arena { v.push(f\"{6}\"); } v.len()",
            "in 'v'",
        ),
        (
            "",
            "let mut v = [\"1\"]; arena { v.set(0, f\"{6}\"); } v.len()",
            "in 'v'",
        ),
        // The container is still older than the arena under its new name.
        (
            "",
            "let mut v: Vec<str> = []; arena { let mut w = take v; w.push(f\"{6}\"); } 1",
            "in 'w'",
        ),
        (
            "",
            "let mut o: Vec<Vec<u64>> = []; arena { o.push([1, 2]); } o.len()",
            "in 'o'",
        ),
        (
            "",
            "let mut m = Map<u64, str>.new(); arena { m.set(1, f\"{6}\"); } m.len()",
            "in 'm'",
        ),
        (
            "",
            "let mut m = Map<str, str>.new(); arena { m.set(\"1\", f\"{6}\"); } m.len()",
            "in 'm'",
        ),
        // The slice is new, but not the vector.
        (
            "",
            "let v = [1, 2, 3, 4]; let mut o = [0]; arena { o = v.slice(1, 3); } o.wrapping_sum()",
            "outer variable 'o'",
        ),
        (
            e,
            "let mut o = \"\"; arena { let e = new E.A { s: f\"{42}\" }; o = match e { E.A as a => a.s, E.B => \"\" }; } o.parse_u64().unwrap_or(0)",
            "outer variable 'o'",
        ),
        // The second time, `s` has the string that the loop made last.
        (
            "",
            "let mut o: Vec<str> = []; for i in 0..3 { arena { let mut s = \"1\"; for j in 0..2 { o.push(s); s = f\"{i}{j}\"; } } } o.len()",
            "in 'o'",
        ),
    ]);
}

#[test]
fn arena_memory_cannot_be_shared_or_returned() {
    all_escape(&[
        (
            "table T { s: str }",
            "arena { T.insert(f\"{6}\"); } T.len()",
            "in table 'T'",
        ),
        (
            "table T { s: str }",
            "let k = T.insert(\"1\"); arena { T[k].s = f\"{6}\"; } T.len()",
            "in table 'T'",
        ),
        (
            "",
            "let c = Channel<str>.new(2); arena { c.send(f\"{6}\"); } c.recv().parse_u64().unwrap_or(0)",
            "3:71: main — cannot send arena-scoped value (str)",
        ),
        (
            "struct P { s: str, n: u64 }",
            "let c: Channel<P> = Channel.new(); arena { c.send(new P { s: f\"{6}\", n: 1 }); } let p: P = c.recv(); p.n",
            "cannot send arena-scoped value (P)",
        ),
        (
            "",
            "let c = Channel<u64>.new(2); arena { let s = f\"{6}\"; spawn { c.send(s.parse_u64().unwrap_or(0)); } } c.recv()",
            "a task cannot use arena-scoped value 's' (str)",
        ),
        (
            "fn f() -> str { arena { return f\"{6}\"; } \"0\" }",
            "f().parse_u64().unwrap_or(0)",
            "2:25: f — cannot return arena-scoped value (str)",
        ),
        (
            "struct P { s: str, n: u64 }
             fn f() -> P { arena { return new P { s: f\"{6}\", n: 1 }; } new P { s: \"\", n: 0 } }",
            "f().n",
            "cannot return arena-scoped value (P)",
        ),
        // The text of the error is in the arena.
        (
            "fn bad(n: u64) -> Result<u64, str> { if n > 1 { return Err(f\"{n}\"); } Ok(n) }
             fn f(n: u64) -> Result<u64, str> { let mut s = 0; arena { s = bad(n)?; } Ok(s) }",
            "match f(3) { Ok(o) => o, Err(e) => e.parse_u64().unwrap_or(0) }",
            "f — cannot return arena-scoped value (str)",
        ),
    ]);
}

#[test]
fn a_call_cannot_keep_arena_memory() {
    let text = "cannot call 'keep' here: it can store arena-scoped values in 'v'";
    let shared = "cannot call 'keep' with or for arena-scoped values";
    all_escape(&[
        (
            "fn keep(mut v: Vec<str>, s: str) { v.push(s); }",
            "let mut v: Vec<str> = []; arena { keep(mut v, f\"{6}\"); } v.len()",
            text,
        ),
        // It makes the string itself, in the arena of its caller.
        (
            "fn keep(mut v: Vec<str>, n: u64) { v.push(f\"{n}\"); }",
            "let mut v: Vec<str> = []; arena { keep(mut v, 6); } v.len()",
            text,
        ),
        (
            "fn add(mut v: Vec<str>, s: str) { v.push(s); }
             fn keep(mut v: Vec<str>, s: str) { add(mut v, s); }",
            "let mut v: Vec<str> = []; arena { keep(mut v, f\"{6}\"); } v.len()",
            text,
        ),
        (
            "struct Q { v: Vec<str> }
             impl Q { fn put(mut self, s: str) { self.v.push(s); } }",
            "let mut q = new Q { v: [] }; arena { q.put(f\"{6}\"); } q.v.len()",
            "in 'q'",
        ),
        (
            "struct B<T> { v: T }
             fn keep<T>(mut b: B<T>, x: T) { b.v = x; }",
            "let mut b = new B<str> { v: \"1\" }; arena { keep(mut b, f\"{6}\"); } b.v.parse_u64().unwrap_or(0)",
            "in 'b'",
        ),
        (
            "fn same<T>(x: T) -> T { x }",
            "let mut s = \"1\"; arena { s = same(f\"{6}\"); } s.parse_u64().unwrap_or(0)",
            "outer variable 's'",
        ),
        (
            "table T { s: str }
             fn keep(s: str) uses { T } { T.insert(s); }",
            "arena { keep(f\"{6}\"); } T.len()",
            shared,
        ),
        (
            "fn keep(c: Channel<str>, s: str) uses { Task } { c.send(s); }",
            "let c = Channel<str>.new(2); arena { keep(c, f\"{6}\"); } c.recv().parse_u64().unwrap_or(0)",
            shared,
        ),
        (
            "fn keep(s: str, c: Channel<u64>) uses { Task } { spawn { c.send(s.parse_u64().unwrap_or(0)); } }",
            "let c = Channel<u64>.new(2); arena { keep(f\"{6}\", c); } c.recv()",
            shared,
        ),
        // `drop` runs at the end of the arena, for a string that `p` had from the start or got later.
        (
            "table T { s: str }
             struct P { s: str, n: u64 }
             struct Q { p: P }
             impl Drop for P { fn drop(self) uses { T } { T.insert(self.s); } }",
            "arena { let q = new Q { p: new P { s: f\"{6}\", n: 1 } }; } T.len()",
            "cannot call 'drop' with or for arena-scoped values",
        ),
        (
            "table T { s: str }
             struct P { s: str, n: u64 }
             impl Drop for P { fn drop(self) uses { T } { T.insert(self.s); } }",
            "arena { let mut p = new P { s: \"1\", n: 1 }; p.s = f\"{6}\"; } T.len()",
            "cannot call 'drop' with or for arena-scoped values",
        ),
        // Foreign code can give back what it gets.
        (
            "extern fn strstr(a: str, b: str) -> str;
             fn find(a: str) -> str uses { Ffi } { sanitize(strstr(a, \"1\")) }",
            "let mut s = \"3\"; arena { s = find(f\"{12}\"); } s.parse_u64().unwrap_or(0)",
            "outer variable 's'",
        ),
        // Any handler of the operation can run.
        (
            "table T { s: str }
             effect Log { fn put(s: str) -> u64; }
             fn save(s: str) -> u64 uses { T } { T.insert(s); 1 }
             fn work() -> u64 uses { Log } { let mut k = 0; arena { k = Log.put(f\"{6}\"); } k }",
            "handle work() with Log { put(s) => save(s), }",
            "work — cannot call 'put' with or for arena-scoped values",
        ),
    ]);
}

#[test]
fn a_closure_cannot_keep_arena_memory() {
    all_escape(&[
        (
            "",
            "let mut v: Vec<str> = []; let g = |x| v.push(f\"{x}\"); arena { g(5); } v.len()",
            "in 'v'",
        ),
        // The arena is in the function that runs the closure.
        (
            "table T { s: str }
             fn each(n: u64, f: fn(u64) -> u64 uses { T }) -> u64 uses { T } { let mut t = 0; for i in 0..n { arena { t += f(i); } } t }",
            "each(4, |x| if true { T.insert(f\"{x}\"); 1 } else { 0 })",
            "in table 'T', which lives on after `arena { ... }` ('each' runs this closure in an arena",
        ),
        (
            "fn fill(f: fn(u64) -> str) -> u64 { let mut v: Vec<str> = []; arena { v.push(f(1)); } v.len() }",
            "fill(|x| f\"{x}\")",
            "fill — cannot store arena-scoped value (str) in 'v'",
        ),
        (
            "fn pick(f: fn(u64) -> str) -> str { f(1) }",
            "let mut s = \"\"; arena { s = pick(|x| f\"{x}5\"); } s.parse_u64().unwrap_or(0)",
            "outer variable 's'",
        ),
        (
            "fn put(mut v: Vec<str>) -> u64 { let f = |x| v.push(f\"{x}\"); arena { f(12); } v.len() }",
            "let mut v: Vec<str> = []; put(mut v)",
            "put — cannot store arena-scoped value (str) in 'v'",
        ),
        // The closure gives back a vector that is not in the arena.
        (
            "fn keep(f: fn(u64) -> Vec<str> uses { Task }) -> u64 uses { Task } { arena { let mut w = f(1); w.push(f\"{6}\"); } 1 }",
            "let c = Channel<Vec<str>>.new(); c.send([]); keep(|x| c.recv())",
            "keep — cannot store arena-scoped value (str) in 'w'",
        ),
        (
            "table T { s: str }
             fn apply(f: fn(u64) -> u64 uses { T }) -> u64 uses { T } { f(3) }
             fn note(x: u64) -> u64 uses { T } { T.insert(f\"{x}\"); x }",
            "let mut n = 0; arena { n = apply(note); } n",
            "'note'",
        ),
        // The task can still run when the arena is gone.
        (
            "fn run(f: fn(u64) -> u64) -> u64 uses { Task } { let c = Channel<u64>.new(1); parallel { spawn { c.send(f(4)); } } c.recv() }",
            "let mut n = 0; arena { let k = f\"{33}\"; n = run(|x| x + k.parse_u64().unwrap_or(0)); } n",
            "a task cannot use arena-scoped value 'k'",
        ),
    ]);
}

/// Its type is not known, so it could point into the arena, but that is no second error.
#[test]
fn a_value_with_an_error_is_not_reported_again() {
    let source = program(
        "",
        "let mut n = 0; arena { let w = [f\"{6}\"]; n = w.nothing(); } n",
    );
    let out = refused(&source, "UNKNOWN_METHOD");
    assert!(!out.contains("ARENA_ESCAPE_VIOLATION"), "{out}");
}

#[test]
fn what_does_not_point_into_the_arena_can_leave_it() {
    all_give(
        "struct P { a: u64, b: u64 }
         enum Opt { Som { v: str }, Non }
         fn mk() -> P { arena { let v = [4, 5]; return new P { a: v[0], b: v[1] }; } new P { a: 0, b: 0 } }
         fn pick(a: str, b: str) -> str { if a.parse_u64().unwrap_or(0) > b.parse_u64().unwrap_or(0) { a } else { b } }
         fn check(n: u64) -> Result<u64, str> { if n > 9 { return Err(\"404\"); } Ok(n) }
         fn work(n: u64) -> Result<u64, str> { let mut s = 0; arena { s = check(n)?; } Ok(s) }
         fn same<T>(x: T) -> T { x }
         struct R { s: str, n: u64 }
         fn read(s: str) -> Result<u64, str> { Ok(s.parse_u64().unwrap_or(0)) }
         fn look(m: Map<str, str>, k: str) -> str { m.get_or(k, \"\") }\n",
        &[
            // Numbers.
            ("let mut n = 0; arena { let v = [1, 2, 3]; n = v.wrapping_sum(); } junk(); n", 6),
            ("let mut v: Vec<u64> = []; for i in 0..4 { arena { let s = f\"{i + 5}\"; v.push(s.parse_u64().unwrap_or(0)); } } junk(); v.wrapping_sum()", 26),
            ("let p = mk(); junk(); p.a * 10 + p.b", 45),
            ("let mut p = new P { a: 1, b: 2 }; arena { p = new P { a: 6, b: 7 }; } junk(); p.a * 10 + p.b", 67),
            ("let c: Channel<P> = Channel.new(); arena { c.send(new P { a: 6, b: 7 }); } junk(); let p: P = c.recv(); p.a * 10 + p.b", 67),
            // A number that was read from a string in the arena.
            ("let mut r = new R { s: \"4\", n: 1 }; arena { let t = f\"{12}\"; r = new R { s: \"13\", n: t.parse_u64().unwrap_or(0) }; } junk(); r.n * 100 + r.s.parse_u64().unwrap_or(0)", 1213),
            ("let mut o: Result<u64, str> = new Result<u64, str>.Ok { value: 1 }; arena { o = read(f\"{12}\"); } junk(); match o { Result<u64, str>.Ok as ok => ok.value, Result<u64, str>.Err as e => 0 }", 12),
            // Only the key was made in the arena, and the result is not from it.
            ("let mut m = Map<str, str>.new(); m[\"k1\"] = \"12\"; let mut s = \"0\"; arena { s = look(m, f\"k{1}\"); } junk(); s.parse_u64().unwrap_or(0)", 12),
            // A string builder and the keys of a map copy the text.
            ("let mut b = StrBuf.new(); for i in 0..4 { arena { b.push_str(f\"{i + 5}\"); } } junk(); b.as_str().parse_u64().unwrap_or(0)", 5678),
            ("let mut m = Map<str, u64>.new(); for i in 0..3 { arena { m.set(f\"k{i}\", i + 5); } } junk(); m.get_or(\"k0\", 0) * 100 + m.get_or(\"k1\", 0) * 10 + m.get_or(\"k2\", 0)", 567),
            // Literals.
            ("let mut m = Map<str, str>.new(); arena { m.set(f\"{1}\", if true { \"6\" } else { \"7\" }); } junk(); m.get_or(\"1\", \"\").parse_u64().unwrap_or(0)", 6),
            ("let k = 3; let mut s = \"0\"; arena { s = match k { 1 | 2 => \"1\", 3..=5 => \"44\", _ => \"2\" }; } junk(); s.parse_u64().unwrap_or(0)", 44),
            ("let mut v: Vec<str> = []; for i in 0..3 { arena { let mut s = \"1\"; for j in 0..2 { v.push(s); s = \"2\"; } } } junk(); v.len() * 100 + v[1].parse_u64().unwrap_or(0)", 602),
            ("match work(30) { Ok(o) => o, Err(e) => e.parse_u64().unwrap_or(0) }", 404),
            ("let mut s = \"1\"; let mut n = 0; arena { s = same(\"6\"); n = same(4); } junk(); n * 10 + s.parse_u64().unwrap_or(0)", 46),
            // What is older than the arena.
            ("let mut s = \"\"; let w = f\"{123}\"; arena { s = pick(w, \"45\"); } junk(); s.parse_u64().unwrap_or(0)", 123),
            ("let w = [f\"{4}\", f\"{5}\"]; let mut v: Vec<str> = []; arena { for s in w { v.push(s); } v.push(w[0]); v.push(w[1]); } junk(); let mut n = 0; for s in v { n = n * 10 + s.parse_u64().unwrap_or(0); } n", 4545),
            ("let w = [\"4\", \"5\", \"6\"]; let mut v: Vec<str> = []; arena { for (i, s) in w.enumerate() { if i > 0 { v.push(s); } } } junk(); v.len() * 10 + v[1].parse_u64().unwrap_or(0)", 26),
            ("let w = [f\"{4}\", f\"{5}\"]; let mut s = \"\"; arena { let e = new Opt.Som { v: w[1] }; s = match e { Opt.Som as b => b.v, Opt.Non => \"\" }; } junk(); s.parse_u64().unwrap_or(0)", 5),
            ("let mut m = Map<u64, str>.new(); m.set(1, f\"{42}\"); let mut s = \"\"; arena { s = m.get_or(1, \"7\"); } let mut t = \"\"; arena { t = m.get_or(2, \"7\"); } junk(); s.parse_u64().unwrap_or(0) * 10 + t.parse_u64().unwrap_or(0)", 427),
            // What a task allocates is not in the arena, and neither is a channel.
            ("let c = Channel<str>.new(2); arena { spawn { c.send(f\"{6}\"); } } junk(); c.recv().parse_u64().unwrap_or(0)", 6),
            ("let mut c = Channel<u64>.new(1); arena { let d = Channel<u64>.new(4); c = d; } junk(); c.send(7); c.recv()", 7),
            // Another variable with the same name.
            ("let mut s = \"7\"; let mut n = 0; arena { if n == 0 { let s = f\"{5}\"; n = s.parse_u64().unwrap_or(0); } s = \"8\"; } junk(); n * 10 + s.parse_u64().unwrap_or(0)", 58),
            ("let mut s = \"7\"; let mut n = 0; arena { let mut s = f\"{5}\"; s = f\"{6}\"; n = s.parse_u64().unwrap_or(0); } junk(); n * 10 + s.parse_u64().unwrap_or(0)", 67),
        ],
    );
}

#[test]
fn a_closure_can_run_in_an_arena() {
    all_give(
        "fn fill(n: u64, f: fn(u64) -> str) -> u64 { let mut v: Vec<str> = []; for i in 0..n { v.push(f(i + 10)); } let mut t = 0; for s in v { t = t * 100 + s.parse_u64().unwrap_or(0); } t }
         fn give(n: u64, f: fn(str) -> u64) -> u64 { let mut t = 0; for i in 0..n { arena { t = t * 100 + f(f\"{i + 10}\"); } } t }
         fn pick(b: bool, f: fn(u64) -> str) -> str { if b { f(1) } else { \"0\" } }
         fn inner(f: fn(u64) -> u64) -> u64 { f(1) }
         fn go(f: fn(u64) -> u64, c: Channel) -> u64 uses { Task } { spawn { c.send(f(1)); } c.recv() }
         fn run(f: fn(u64) -> u64) -> u64 uses { Task } { let c = Channel<u64>.new(1); parallel { spawn { c.send(f(4)); } } c.recv() }\n",
        &[
            ("let mut n = 0; arena { n = fill(4, |x| f\"{x}\"); } n", 10111213),
            ("let k = 3; give(3, |s| s.parse_u64().unwrap_or(0) + k)", 131415),
            ("let mut n = 0; arena { n = Str.to_u64(pick(true, |x| f\"{x}5\")); } n", 15),
            ("let mut n = 0; let g = |x| x + 5; arena { n = inner(g); } n", 6),
            ("let mut n = 0; let c = Channel.new(2); arena { let k = 4; n = go(|x| x + k, c); } n", 5),
            ("let mut n = 0; arena { let k = 3; n = run(|x| x + k); } n", 7),
        ],
    );
    // Native code cannot call an effect operation in an arena.
    let source = program(
        "effect Log { fn put(s: str) -> u64; }
         fn work() -> u64 uses { Log } { let mut k = 0; arena { k = Log.put(f\"{6}\"); } k }",
        "handle work() with Log { put(s) => s.parse_u64().unwrap_or(0) * 2, }",
    );
    runs(&source, &[&["run"]], "12");
}

/// The arenas that the compiler puts around the rounds of loops and in functions.
fn automatic(source: &str) -> usize {
    let mut module = axiom::parser::parse_module(source).unwrap();
    axiom::opt::mono::specialize_module(&mut module).auto_arenas_promoted
}

#[test]
fn an_automatic_arena_does_not_free_what_an_older_value_keeps() {
    let fns = "fn put(mut v: Vec<str>, i: u64) { v.push(f\"{i + 40}\"); }
         fn put_all(mut v: Vec<str>, i: u64) -> u64 { let mut m = Map<u64, u64>.new(); m[i] = 40; v.push(f\"{m.get_or(i, 0) + i}\"); v.len() }
         fn add(mut v: Vec<str>, s: str) -> u64 { v.push(s); 1 }
         fn each(n: u64, mut v: Vec<str>) -> u64 { let f = |x| add(mut v, f\"{x + 40}\"); let mut t = 0; for i in 0..n { let s = f\"{i}\"; t += f(s.parse_u64().unwrap_or(0)); } t }\n";
    let cases = [
        // `w` has the container for a part of each round.
        (
            "let mut v = [\"12\", \"13\"]; for i in 0..3 { let mut w = take v; w[0] = f\"{i + 40}\"; v = take w; } junk(); v[0].parse_u64().unwrap_or(0)",
            42,
        ),
        (
            "let mut v = [\"12\", \"13\"]; for i in 0..3 { let mut w = take v; w.push(f\"{i + 40}\"); v = take w; } junk(); v[2].parse_u64().unwrap_or(0)",
            40,
        ),
        (
            "let mut m = Map<u64, str>.new(); for i in 0..3 { let mut w = take m; w.set(1, f\"{i + 40}\"); m = take w; } junk(); m.get_or(1, \"\").parse_u64().unwrap_or(0)",
            42,
        ),
        (
            "let mut m = Map<u64, Vec<str>>.new(); m[1] = [\"1\"]; for i in 0..3 { let mut w = m.get(1); w.push(f\"{i + 40}\"); } junk(); m.get(1)[3].parse_u64().unwrap_or(0)",
            42,
        ),
        // A function keeps it, in the arena of the loop or in its own.
        (
            "let mut v = [\"12\", \"13\"]; for i in 0..3 { put(mut v, i); let k = f\"{i}\"; } junk(); v[2].parse_u64().unwrap_or(0)",
            40,
        ),
        (
            "let mut v = [\"12\", \"13\"]; let mut n = 0; for i in 0..3 { n += put_all(mut v, i); } junk(); n * 100 + v[2].parse_u64().unwrap_or(0)",
            1240,
        ),
        // A closure keeps it.
        (
            "let mut v: Vec<str> = []; let mut t = 0; for i in 0..4 { let s = f\"{i}\"; let f = |x| add(mut v, f\"{x + 40}\"); t += f(i); } junk(); t * 100 + v[0].parse_u64().unwrap_or(0)",
            440,
        ),
        (
            "let mut v: Vec<str> = []; let n = each(4, mut v); junk(); n * 100 + v[0].parse_u64().unwrap_or(0)",
            440,
        ),
    ];
    for (body, value) in cases {
        let source = program(&format!("{JUNK}{fns}"), body);
        assert_eq!(automatic(&source), 0, "{source}");
        // In `main`, as another function can have one arena for everything.
        runs(&source, ENGINES, &value.to_string());
        runs(&source, &[LLVM], &value.to_string());
    }
}

#[test]
fn a_loop_that_only_keeps_numbers_has_an_automatic_arena() {
    let fns = "struct P { s: str, n: u64 }
         fn twice(s: str) -> str { f\"{s}{s}\" }
         fn total(v: Vec<u64>) -> u64 { let mut t = 0; for x in v { t += x; } t }\n";
    let cases = [
        ("let s = f\"{i}\"; n += s.len();", 5),
        (
            "let a = f\"{i}\"; let b = a; n = n + Str.len(Str.concat(b, a));",
            10,
        ),
        (
            "let s = Str.concat(words.get(i % 2), \"x\"); n = n + Str.to_u64(Str.slice(s, 0, 1));",
            7,
        ),
        (
            "let w = words.clone(); let s = w[1].trim_ascii(); n += s.parse_u64().unwrap_or(0);",
            10,
        ),
        (
            "let mut v: Vec<str> = []; v.push(f\"{i}\"); let mut w = take v; w.push(\"5\"); n += w.len();",
            10,
        ),
        (
            "let p = new P { s: f\"{i}\", n: i }; n = n + p.s.parse_u64().unwrap_or(0) + p.n;",
            20,
        ),
        ("for j in 0..3 { let s = f\"{i}{j}\"; n += s.len(); }", 30),
        (
            "n += twice(\"ab\").len(); let v = [i, 1]; n += total(v);",
            35,
        ),
    ];
    let bodies: Vec<_> = (cases.iter())
        .map(|(round, value)| {
            let body = format!(
                "let words = [\"1\", \"2\"]; let mut n = 0; for i in 0..5 {{ {round} }} n + words.len() - 2"
            );
            (body, *value)
        })
        .collect();
    for (body, _) in &bodies {
        let source = program(fns, body);
        assert_eq!(automatic(&source), 1, "{source}");
    }
    let bodies: Vec<_> = (bodies.iter())
        .map(|(body, value)| (body.as_str(), *value))
        .collect();
    all_give(fns, &bodies);
}

/// The archive has a copy of the tensor, which must not be in the arena of the caller.
#[test]
fn an_archive_keeps_its_tensors() {
    let archive = |add: &str, is_right: &str| {
        program(
            "",
            &format!(
                "let mut g = Gguf.new(); arena {{ let t = Tensor.fill(8, 8, 3.0); g.{add}(\"a\", t); }}
                 arena {{ let j = Tensor.fill(8, 8, 9.0); let k = Tensor.fill(8, 8, 9.0); }}
                 let t = g.get_tensor(\"a\"); if {is_right} {{ 1 }} else {{ 0 }}"
            ),
        )
    };
    let copied = archive("add_tensor", "t.sum() == 192.0");
    let packed = archive("add_q4_tensor", "t.sum() > 180.0 && t.sum() < 200.0");
    for source in [copied, packed] {
        runs(&source, ENGINES, "1");
        runs(&source, &[LLVM], "1");
    }
}

#[test]
fn a_container_grows_where_it_was_made() {
    // The type, how to add to `v` and to another one, and how to add up `v` in `s`.
    let containers = [
        (
            "Vec<u64>",
            "v.push(i);",
            "w.push(7777);",
            "s = v.wrapping_sum();",
            4950,
        ),
        (
            "Vec<u8>",
            "v.push(i % 7);",
            "w.push(99);",
            "s = v.wrapping_sum();",
            295,
        ),
        (
            "Vec<f32>",
            "v.push(0.5);",
            "w.push(9.5);",
            "if v.sum() == 50.0 { s = v.len(); }",
            100,
        ),
        (
            "Vec<str>",
            "v.push(\"7\");",
            "w.push(\"99999\");",
            "for x in v { s += x.parse_u64().unwrap_or(0); }",
            700,
        ),
        (
            "Map<u64, u64>",
            "v[i] = i * 2;",
            "w[i] = 7777;",
            "for i in 0..100 { s += v.get_or(i, 5); }",
            9900,
        ),
        (
            "Map<str, u64>",
            "v.set(f\"k{i}\", i * 2);",
            "w.set(f\"j{i}\", 7777);",
            "for i in 0..100 { s = s + v.get_or(f\"k{i}\", 5); }",
            9900,
        ),
        (
            "StrBuf",
            "v.push_str(\"abc\");",
            "w.push_str(\"zzzzz\");",
            "s = v.as_str().count_byte(98);",
            100,
        ),
    ];
    let mut cases = Vec::new();
    for (ty, add, add_other, total, value) in containers {
        let body = format!(
            "let mut v = {ty}.new(); for i in 0..3 {{ {add} }}
             arena {{ for i in 3..100 {{ {add} }} }}
             arena {{ let mut w = {ty}.new(); for i in 0..300 {{ {add_other} }} }}
             {total}"
        );
        cases.push((format!("let mut s = 0; arena {{ {body} }} s"), value));
        cases.push((format!("let mut s = 0; {body} s"), value));
    }
    // A function grows it in its own arena.
    let body = "let mut s = 0; arena { let mut v: Vec<u64> = []; v.push(1); grow(mut v);
         arena { let mut w: Vec<u64> = []; for i in 0..300 { w.push(7777); } } s = v.wrapping_sum(); } s";
    cases.push((body.into(), 4951));
    let cases: Vec<_> = (cases.iter())
        .map(|(body, n)| (body.as_str(), *n))
        .collect();
    all_give(
        "fn grow(mut v: Vec<u64>) { arena { for i in 0..100 { v.push(i); } } }\n",
        &cases,
    );
}

#[test]
fn a_strbuf_snapshot_in_an_arena_cannot_escape() {
    let p = "struct P { s: str, n: u64 }";
    let mk = "fn mk(sb: StrBuf) -> str { sb.as_str() }";
    all_escape(&[
        (
            "",
            "let mut sb = StrBuf.new(); sb.push_str(\"12\"); let mut s = \"1\"; arena { s = sb.as_str(); } s.parse_u64().unwrap_or(0)",
            "outer variable 's'",
        ),
        (
            p,
            "let mut sb = StrBuf.new(); sb.push_str(\"12\"); let mut p = new P { s: \"1\", n: 1 }; arena { p.s = sb.as_str(); } p.s.parse_u64().unwrap_or(0)",
            "in 'p'",
        ),
        (
            "",
            "let mut sb = StrBuf.new(); sb.push_str(\"12\"); let mut v: Vec<str> = []; arena { v.push(sb.as_str()); } v.len()",
            "in 'v'",
        ),
        (
            mk,
            "let mut sb = StrBuf.new(); sb.push_str(\"12\"); let mut s = \"1\"; arena { s = mk(sb); } s.parse_u64().unwrap_or(0)",
            "outer variable 's'",
        ),
    ]);
}

#[test]
fn automatic_arena_handles_strbuf_snapshots_safely() {
    // An escaping snapshot in a loop must not get an automatic arena that frees `last`.
    let escaping = program(
        JUNK,
        "let mut sb = StrBuf.new(); let mut last = \"0\"; let mut i = 0;
         while i < 5 {
             sb.clear();
             sb.push_u64(i + 40);
             let t = sb.as_str();
             last = t;
             i += 1;
         }
         junk();
         last.parse_u64().unwrap_or(0)",
    );
    assert_eq!(automatic(&escaping), 0, "{escaping}");
    runs(&escaping, ENGINES, "44");
    runs(&escaping, &[LLVM], "44");

    // A copying snapshot passed to a non-escaping function in a loop promotes an automatic arena.
    let copying = program(
        "fn measure(s: str) -> u64 { s.len() }",
        "let mut sb = StrBuf.new(); sb.push_str(\"hello\"); let mut n = 0;
         for _i in 0..5 { n += measure(sb.as_str()); }
         n",
    );
    assert_eq!(automatic(&copying), 1, "{copying}");
    runs(&copying, ENGINES, "25");
    runs(&copying, &[LLVM], "25");

    // A pure borrowed query in a loop stays borrow-only without adding an automatic arena.
    let borrowing = program(
        "",
        "let mut sb = StrBuf.new();
         while sb.as_str().len() < 5 { sb.push_byte(97); }
         sb.len()",
    );
    assert_eq!(automatic(&borrowing), 0, "{borrowing}");
    runs(&borrowing, ENGINES, "5");
    runs(&borrowing, &[LLVM], "5");
}
