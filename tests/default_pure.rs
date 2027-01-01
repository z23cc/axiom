use crate::engines;
use crate::support;

use engines::{ENGINES, refused, runs};

const INTERPRETER: &[&[&str]] = &[&["run"]];

fn rejects(items: &str, code: &str, symbol: &str) -> String {
    let source = format!("module demo\n{items}");
    let out = refused(&source, code);
    let mut errors = out.lines().filter(|line| line.contains("✗ ["));
    let error = errors.next().unwrap();
    assert!(
        error.contains(&format!(": {symbol} —")) && errors.next().is_none(),
        "{source}\n{out}"
    );
    error.to_string()
}

/// A second name for a borrowed container is refused, and so is the change through it. A move is
/// refused too, and a copy can change. `of` gives `f` with the value of the second name.
fn rejects_a_second_name(of: impl Fn(&str) -> String, container: &str) {
    let source = format!("module demo\n{}", of(container));
    let out = refused(&source, "CONTAINER_ALIAS");
    let errors: Vec<&str> = out.lines().filter(|line| line.contains("✗ [")).collect();
    let codes = ["[CONTAINER_ALIAS]", "[MVS_IMMUTABLE_BORROW_AS_MUT]"];
    assert!(
        errors.len() == codes.len()
            && (errors.iter().zip(codes))
                .all(|(error, code)| error.contains(code) && error.contains(": f —")),
        "{source}\n{out}"
    );
    let copy = format!("module demo\n{}", of(&format!("{container}.clone()")));
    support::cli(&copy, &["check"], 0);
}

#[test]
fn a_borrow_stays_read_only_through_other_names_and_elements() {
    for items in [
        "fn f(v: Vec<Vec<u64>>) { v[0].push(1); }",
        "fn f(v: Vec<Vec<u64>>) { v.get(0).push(1); }",
        "fn grow(mut x: Vec<u64>) { x.push(1); } fn f(v: Vec<Vec<u64>>) { grow(mut v[0]); }",
        "fn f(m: Map<u64, Vec<u64>>) { let mut w = m.get(1); w.push(1); }",
        "fn f(m: Map<u64, Vec<u64>>, d: Vec<u64>) { let mut w = m.get_or(1, d); w.push(1); }",
        "fn f(d: Vec<u64>) { let m = Map<u64, Vec<u64>>.new(); let mut w = m.get_or(1, d); w.push(1); }",
        "fn f(t: Tensor) { let mut w = t; w.set(0, 0, 5.0); }",
    ] {
        rejects(items, "MVS_IMMUTABLE_BORROW_AS_MUT", "f");
    }
    for (items, container) in [
        ("fn f(v: Vec<u64>) { let mut w = §; w.push(1); }", "v"),
        (
            "fn f(v: Vec<u64>) { let mut w = Vec.new(); w = §; w.push(1); }",
            "v",
        ),
        (
            "fn f(v: Vec<Vec<u64>>) { for row in v { let mut w = §; w.push(1); } }",
            "row",
        ),
        (
            "fn f(v: Option<Vec<u64>>) { v.map(|row| if true { let mut w = §; w.push(1); 1 } else { 0 }); }",
            "row",
        ),
        (
            "fn f(v: Result<Vec<u64>, u64>) { v.map(|row| if true { let mut w = §; w.push(1); 1 } else { 0 }); }",
            "row",
        ),
        (
            "fn f(v: Vec<u64>) { v.map(|n| if true { let mut w = §; w.push(n); n } else { 0 }); }",
            "v",
        ),
        (
            "fn f(v: Vec<u64>) { v.filter(|n| if true { let mut w = §; w.push(n); true } else { false }); }",
            "v",
        ),
        (
            r#"fn f(b: StrBuf) { let mut w = §; w.push_str("x"); }"#,
            "b",
        ),
    ] {
        rejects_a_second_name(|value| items.replace('§', value), container);
    }
    for items in [
        "fn f(v: Vec<u64>) { let mut w = take v; w.push(1); }",
        r#"fn f(b: StrBuf) { let mut w = take b; w.push_str("x"); }"#,
    ] {
        rejects(items, "MVS_MOVE_FROM_BORROW", "f");
    }
}

#[test]
fn containers_cannot_keep_borrowed_storage() {
    for items in [
        "fn f(v: Vec<u64>) { let mut rows = Vec<Vec<u64>>.new(); rows.push(v); }",
        "fn f(v: Vec<u64>) { let mut m = Map<u64, Vec<u64>>.new(); m.set(1, v); }",
        "table T { values: Vec<u64> } fn f(v: Vec<u64>) uses { T } { T.insert(v); }",
        "table T { values: Vec<u64> } fn f(v: Vec<u64>, k: Key<T>) uses { T } { T[k].values = v; }",
        "struct B { values: Vec<u64> } fn f(v: Vec<u64>) { let b = new B { values: v }; }",
        "fn f(v: Vec<u64>) { let rows: Vec<Vec<u64>> = [v]; }",
        "struct B { values: Vec<u64> } fn f(b: B) { let rows = [b]; }",
    ] {
        rejects(items, "MVS_MOVE_FROM_BORROW", "f");
    }
}

/// The default of `get_or` belongs to the caller, like an element of the map.
#[test]
fn a_function_cannot_give_away_the_default_of_a_map() {
    let map = "m: Map<u64, Vec<u64>>, d: Vec<u64>";
    for (items, code) in [
        (
            format!("fn f({map}) -> Vec<u64> {{ m.get_or(1, d) }}"),
            "MVS_BORROW_ESCAPE_RETURN",
        ),
        (
            format!("fn f({map}) -> Vec<u64> {{ let c = m.get_or(1, d); c }}"),
            "MVS_BORROW_ESCAPE_RETURN",
        ),
        (
            format!("fn f({map}) {{ let g = |k| m.get_or(k, d); g(1); }}"),
            "MVS_BORROW_ESCAPE_RETURN",
        ),
        (
            format!("fn eat(take v: Vec<u64>) {{ }} fn f({map}) {{ eat(take m.get_or(1, d)); }}"),
            "MVS_MOVE_FROM_BORROW",
        ),
        (
            format!(
                "struct B {{ v: Vec<u64> }} fn f({map}) {{ let b = new B {{ v: m.get_or(1, d) }}; }}"
            ),
            "MVS_MOVE_FROM_BORROW",
        ),
    ] {
        rejects(&items, code, "f");
    }
    runs(
        "module demo
        fn f(m: Map<u64, u64>, d: u64) -> u64 { m.get_or(1, d) }
        fn main() -> u64 { let mut m = Map<u64, u64>.new(); m.set(2, 5); f(m, 7) }",
        ENGINES,
        "7",
    );
}

#[test]
fn a_mutable_receiver_cannot_share_storage_with_an_argument() {
    let buffer = "struct B { v: Vec<u64> }
        impl B {
            fn add(mut self, v: Vec<u64>) { self.v.push(v.len()); }
            fn merge(mut self, b: B) { self.v.push(b.v.len()); }
        }";
    for call in ["b.add(b.v)", "b.merge(b)"] {
        let items = format!("{buffer} fn f(mut b: B) {{ {call}; }}");
        rejects(&items, "MVS_ALIASING_VIOLATION", "f");
    }
}

const CHANGES: &str = "module demo
    struct P { a: u64 }
    impl P {
        fn put(mut self, x: u64) -> u64 { self.a += x; self.a }
        fn count(self, mut n: u64, x: u64) -> u64 { n += x; n + self.a }
    }
    fn add(mut n: u64, x: u64) -> u64 { n += x; n }
    fn onto(x: u64, mut n: u64) -> u64 { n += x; n }
    fn three(mut n: u64, x: u64, y: u64) -> u64 { n += x + y; n }
    fn inc(mut n: u64) -> u64 { n += 1; n }
    fn id(n: u64) -> u64 { n }
    fn keep<T>(mut n: u64, x: T) -> T { n += 1; x }
    fn push(mut v: Vec<u64>, x: u64) -> u64 { v.push(x); v.len() }
    fn len(v: Vec<u64>) -> u64 { v.len() }
    fn put(mut p: P, x: u64) -> u64 { p.a += x; p.a }";

#[test]
fn an_argument_cannot_change_what_an_argument_before_it_lends() {
    for call in [
        "add(mut n, inc(mut n))",
        "add(mut n, 1 + inc(mut n))",
        "add(mut n, if n == 1 { n = 5; 2 } else { 3 })",
        "three(mut n, 1, inc(mut n))",
        "keep(mut n, inc(mut n))",
        "p.count(mut n, inc(mut n))",
        "push(mut v, push(mut v, 7))",
        "push(mut v, v.pop())",
        "put(mut p, put(mut p, 2))",
        "put(mut p, p.put(2))",
        "add(mut p.a, inc(mut p.a))",
    ] {
        let source = format!(
            "{CHANGES} fn main() -> u64 {{
                let mut n = 1; let mut v = [1, 2]; let mut p = new P {{ a: 1 }};
                {call} + n + v.len() + p.a
            }}"
        );
        let out = refused(&source, "MVS_ALIASING_VIOLATION");
        assert!(out.contains("this argument changes '"), "{call}\n{out}");
    }
}

#[test]
fn arguments_can_read_what_a_call_changes_and_change_it_one_after_the_other() {
    for (body, value) in [
        ("add(mut n, id(n)) * 100 + n", "202"),
        ("add(mut n, n + 1) * 100 + n", "303"),
        ("onto(inc(mut n), mut n) * 100 + n", "404"),
        ("inc(mut n) * 10 + inc(mut n)", "23"),
        ("add(mut n, inc(mut p.a)) * 100 + n + p.a", "305"),
        ("push(mut v, len(v)) * 100 + v[2]", "302"),
        ("p.put(p.a) * 100 + p.a", "202"),
        ("p.put(put(mut p, 2)) * 100 + p.a", "606"),
        ("let x = inc(mut n); add(mut n, x) * 100 + n", "404"),
    ] {
        let source = format!(
            "{CHANGES} fn main() -> u64 {{
                let mut n = 1; let mut v = [1, 2]; let mut p = new P {{ a: 1 }}; {body}
            }}"
        );
        runs(&source, ENGINES, value);
    }
}

#[test]
fn a_function_can_change_copies_owned_values_and_mutable_arguments() {
    for (items, value) in [
        ("fn f(v: Vec<u64>) { let mut w = v.slice(0, v.len()); w.push(1); w.set(0, 9); }
          fn main() -> u64 { let v = [1, 2]; f(v); v.len() * 10 + v[0] }", "21"),
        ("struct C { n: u64 } impl C { fn bump(mut self) { self.n += 1; } }
          fn f(c: C) -> u64 { let mut d = c; d.bump(); d.n }
          fn main() -> u64 { let c = new C { n: 1 }; let r = f(c); c.n * 10 + r }", "12"),
        ("fn add(mut w: Vec<u64>) { w.push(1); } fn grow(mut v: Vec<u64>) { add(mut v); }
          fn main() -> u64 { let mut v = [1]; grow(mut v); v.len() }", "2"),
        ("fn grow(mut v: Vec<u64>) { let mut w = v.clone(); w.push(1); }
          fn main() -> u64 { let mut v = [1]; grow(mut v); v.len() }", "1"),
        ("struct B { v: Vec<u64> } fn own(take v: Vec<u64>) -> u64 { let mut b = new B { v: v }; b.v.push(3); b.v.len() }
          fn main() -> u64 { let v = [1, 2]; own(take v) }", "3"),
    ] {
        runs(&format!("module demo\n{items}"), ENGINES, value);
    }
    let alias = "fn f(mut v: Vec<u64>) { let mut w = v; w.push(1); }";
    rejects(alias, "CONTAINER_ALIAS", "f");
}

// The JIT cannot lower Vec<Vec<u64>>.new, cs.get, or closures produced by if and match.
#[test]
fn nested_locals_copies_and_selected_closures_run_in_the_interpreter() {
    let rows =
        "fn main() -> u64 { let mut vs = Vec<Vec<u64>>.new(); let v = [1, 2]; vs.push(take v);
          vs[0].push(3); let mut x = vs.get(0); x.push(4); § vs[0].len() }";
    let each = |row: &str| {
        rows.replace(
            '§',
            &format!("for row in vs {{ let mut y = {row}; y.push(5); }}"),
        )
    };
    rejects(&each("row"), "CONTAINER_ALIAS", "main");
    let by_index = "for i in 0..vs.len() { let mut y = vs.get(i); y.push(5); }";
    for (items, value) in [
        (rows.replace('§', by_index).as_str(), "5"),
        (&each("row.clone()"), "4"),
        (
            "struct C { n: u64 } impl C { fn bump(mut self) { self.n += 1; } }
          fn f(cs: Vec<C>) { let mut c = cs[0]; c.bump(); }
          fn main() -> u64 { let mut cs = Vec<C>.new(); cs.push(new C { n: 1 }); f(cs); cs[0].n }",
            "1",
        ),
        (
            "fn main() -> u64 { let c = if true { |x| x + 1 } else { |x| x + 2 }; c(1) }",
            "2",
        ),
        (
            "fn main() -> u64 { let c = match 3 { 3 => |x| x + 1, _ => |x| x + 2 }; c(1) }",
            "2",
        ),
    ] {
        runs(&format!("module demo\n{items}"), INTERPRETER, value);
    }
}

#[test]
fn callbacks_cannot_use_the_callers_effects_or_change_captures() {
    let helpers = "struct P { n: u64 }
        fn apply(step: fn(u64) -> u64) -> u64 { step(3) }
        fn stamp(x: u64) -> u64 uses { Clock } { Clock.now_ns() }";
    for body in [
        "v.map(|x| Clock.now_ns());",
        "v.filter(|x| Clock.now_ns() > x);",
        "v.fold(0, |a, x| Clock.now_ns());",
        "v.any(|x| Clock.now_ns() > x);",
        "let o = new Option<u64>.Some { value: 1 }; o.map(stamp);",
        "let r = new Result<u64, u64>.Ok { value: 1 }; r.map(|x| Clock.now_ns());",
        "let r = new Result<u64, u64>.Err { error: 1 }; r.map_err(|x| Clock.now_ns());",
        "apply(stamp);",
        "apply(|x| Clock.now_ns());",
        "let g = |x| Clock.now_ns(); apply(g);",
        "let mut w = [0]; v.map(|x| if true { w.push(x); x } else { 0 });",
        "let mut p = new P { n: 0 }; v.map(|x| if true { p.n = x; x } else { 0 });",
        "let mut n = 0; apply(|x| if true { n = x; n } else { 0 });",
    ] {
        let items = format!("{helpers} fn f() uses {{ Clock }} {{ let v = [1, 2]; {body} }}");
        rejects(&items, "CALLBACK_EFFECT", "f");
    }
    let items = "effect Ask { fn q(a: u64) -> u64; }
        fn need(a: u64) -> u64 uses { Ask } { Ask.q(a) }
        fn apply(g: fn(u64) -> u64, n: u64) -> u64 { g(n) }
        fn f(a: u64) -> u64 { apply(need, a) }";
    rejects(items, "CALLBACK_EFFECT", "f");
    for body in [
        "apply(|x| Clock.now_ns());",
        "let mut v = [1]; let g = |x| if true { v.push(x); x } else { 0 }; apply(g);",
    ] {
        let items = format!(
            "fn apply(step: fn(u64) -> u64 uses {{ Console }}) -> u64 uses {{ Console }} {{ step(4) }}
             fn f() uses {{ Console, Clock }} {{ {body} }}"
        );
        rejects(&items, "CALLBACK_EFFECT", "f");
    }
    for mode in ["mut", "take"] {
        let items = format!(
            "fn size({mode} v: Vec<u64>) -> u64 {{ v.len() }}
             fn apply(v: Vec<u64>, step: fn(Vec<u64>) -> u64) -> u64 {{ step(v) }}
             fn f(v: Vec<u64>) -> u64 {{ apply(v, size) }}"
        );
        let error = rejects(&items, "CALLBACK_EFFECT", "f");
        assert!(error.contains(mode), "{error}");
    }
}

#[test]
fn calling_a_function_value_requires_its_effects() {
    for items in [
        "fn f(step: fn(u64) -> u64 uses { Clock }) -> u64 { step(1) }",
        "fn f() -> u64 { let g = |x| Clock.now_ns(); g(1) }",
        "fn f() -> u64 { let g = |x| Clock.now_ns(); let h = g; h(1) }",
    ] {
        let error = rejects(items, "UNDECLARED_EFFECT", "f");
        assert!(error.contains("Clock"), "{error}");
    }
    let items = "fn f() -> u64 uses { Clock } {
        let check = |x| Clock.now_ns() > x;
        let mut i = 0;
        while i < 3 invariant { check(i) } { i += 1; }
        i
    }";
    let error = rejects(items, "CONTRACT_EFFECT", "f");
    assert!(error.contains("Clock"), "{error}");
}

#[test]
fn callbacks_can_read_captures_and_use_declared_effects() {
    let helpers = "module demo
        fn apply(step: fn(u64) -> u64 uses { Console }) -> u64 uses { Console } { step(4) }
        fn show(x: u64) -> u64 uses { Console } { Console.print(x); x + 1 }
        fn inc(x: u64) -> u64 { x + 1 }";
    for (body, value) in [
        ("apply(show)", "5"),
        (
            "apply(|x| if true { Console.print(x); x + 1 } else { 0 })",
            "5",
        ),
        ("let f = |x| show(x); f(2)", "3"),
        (
            "let mut v = Vec.new(); let f = |x| v.push(x); f(1); f(2); v.len()",
            "2",
        ),
        (
            "let n = 10; let v = [1, 2, 3]; v.filter(|x| x > 1).map(|x| x + n).fold(0, |a, x| a + x)",
            "25",
        ),
        (
            "let o = new Option<u64>.Some { value: 3 }; o.map(inc).unwrap_or(0)",
            "4",
        ),
    ] {
        let source = format!("{helpers} fn main() -> u64 uses {{ Console }} {{ {body} }}");
        runs(&source, ENGINES, value);
    }
    runs(
        "module demo\nfn main() -> u64 { let g = |x| Clock.now_ns(); 1 }",
        ENGINES,
        "1",
    );
}

#[test]
fn a_handler_covers_calls_but_does_not_change_the_callback_type() {
    let items = "effect E { fn op(x: u64) -> u64; }
        fn g(x: u64) -> u64 uses { E } { E.op(x) }
        fn apply(step: fn(u64) -> u64) -> u64 { step(1) }";
    for expr in [
        "apply(|x| E.op(x))",
        "apply(g)",
        "(0..3).map(|x| E.op(x)).sum()",
    ] {
        let source =
            format!("{items} fn f() -> u64 {{ handle {expr} with E {{ op(y) => y + 10, }} }}");
        rejects(&source, "CALLBACK_EFFECT", "f");
    }
    for (body, engines) in [
        ("handle g(1) with E { op(y) => y + 10, }", ENGINES),
        // The JIT cannot lower a closure called inside a handler.
        (
            "let c = |x| E.op(x); handle c(1) with E { op(y) => y + 10, }",
            INTERPRETER,
        ),
        (
            "handle if true { let c = |x| E.op(x); c(1) } else { 0 } with E { op(y) => y + 10, }",
            INTERPRETER,
        ),
    ] {
        runs(
            &format!("module demo\n{items} fn main() -> u64 {{ {body} }}"),
            engines,
            "11",
        );
    }
}

const GUARD: &str = "struct G { n: u64 }
    impl Drop for G { fn drop(self) uses { Console } { Console.print(self.n); } }
    impl G { fn read(self) -> u64 { self.n } }
    fn mk() -> G { new G { n: 3 } }";

#[test]
fn dropping_a_temporary_requires_the_drop_effect() {
    let helpers = "fn read(g: G) -> u64 { g.n }
        struct Builder { n: u64 }
        impl Builder { fn build(self) -> G { new G { n: self.n } } }
        fn start() -> Builder { new Builder { n: 3 } }";
    for body in [
        "mk(); 0",
        "read(mk())",
        "mk().n",
        "mk().read()",
        "start().build().read()",
        "new G { n: 4 }; 0",
        "read(new G { n: 4 })",
        "match mk() { let g => g.n }",
        "if mk().read() == 3 { 1 } else { 0 }",
        "let g = mk(); g.n",
    ] {
        let items = format!("{GUARD} {helpers} fn f() -> u64 {{ {body} }}");
        let error = rejects(&items, "UNDECLARED_EFFECT", "f");
        assert!(error.contains("Console"), "{error}");
    }
    let items = format!(
        "{GUARD} fn o() -> Option<G> {{ new Option<G>.Some {{ value: mk() }} }}
        fn f() -> Option<u64> {{ o()?; new Option<u64>.Some {{ value: 1 }} }}"
    );
    rejects(&items, "UNDECLARED_EFFECT", "f");
    // The call itself requires Console. The transferred temporary incurs no second drop.
    let items = format!(
        "{GUARD} fn eat(take g: G) -> u64 uses {{ Console }} {{ g.n }}
        fn f() -> u64 {{ eat(take mk()) }}"
    );
    let error = rejects(&items, "UNDECLARED_EFFECT", "f");
    assert!(
        error.contains("eat") && error.contains("Console"),
        "{error}"
    );

    // Ownership of a named parameter requires the effect even when the body returns it.
    let items = format!("{GUARD} fn id(take g: G) -> G {{ g }}");
    let error = rejects(&items, "UNDECLARED_EFFECT", "id");
    assert!(error.contains("Console"), "{error}");
}

#[test]
fn a_returned_temporary_is_owned_by_the_recipient() {
    for (items, body) in [
        ("fn f() -> G { mk() }", "let g = f(); g.n"),
        (
            "fn f() -> G { if true { return mk(); } new G { n: 1 } }",
            "let g = f(); g.n",
        ),
        (
            "struct W { g: G } fn f() -> W { new W { g: mk() } }",
            "let w = f(); w.g.n",
        ),
        (
            "fn f() -> Option<G> { new Option<G>.Some { value: mk() } }",
            "match f() { Option<G>.Some as g => g.value.n, Option<G>.None => 0 }",
        ),
        (
            "fn id(take g: G) -> G uses { Console } { g }",
            "let g = id(take mk()); g.n",
        ),
        (
            "fn o() -> Option<G> { new Option<G>.Some { value: mk() } }
             fn f() -> Option<G> { new Option<G>.Some { value: o()? } }",
            "match f() { Option<G>.Some as g => g.value.n, Option<G>.None => 0 }",
        ),
        (
            "fn r() -> Result<u64, G> { new Result<u64, G>.Err { error: mk() } }
             fn f() -> Result<u64, G> { let v = r()?; new Result<u64, G>.Ok { value: v } }",
            "match f() { Result<u64, G>.Ok as v => v.value, Result<u64, G>.Err as e => e.error.n }",
        ),
    ] {
        let source = format!(
            "module demo\n{GUARD} {items} fn main() -> u64 uses {{ Console }} {{ {body} }}"
        );
        runs(&source, ENGINES, "3");
    }
}

#[test]
fn generic_calls_account_for_drop_after_specialization() {
    let helpers = "fn discard<T>(take x: T) -> u64 { 0 }
        fn two<T>(take x: T) -> u64 { discard(take x) }
        fn id<T>(take x: T) -> T { x }
        fn hold<T>(take x: T) -> u64 { let y = id(take x); 0 }";
    for name in ["discard", "two", "hold"] {
        let items = format!("{GUARD} {helpers} fn main() -> u64 {{ {name}(take mk()) }}");
        let error = rejects(&items, "UNDECLARED_EFFECT", "main");
        assert!(
            error.contains(&format!("calling '{name}'")) && error.contains("Console"),
            "{error}"
        );
        for (uses, arg) in [("uses { Console }", "mk()"), ("", "1")] {
            let source = format!(
                "module demo\n{GUARD} {helpers} fn main() -> u64 {uses} {{ {name}(take {arg}) }}"
            );
            runs(&source, ENGINES, "0");
        }
    }
}

#[test]
fn an_imported_callback_keeps_its_definition_unless_shadowed() {
    let root = "module demo
        import other;
        fn cb(x: u64) -> u64 { x + 100 }
        fn apply(n: u64) -> u64 { 12 }
        fn main() -> u64 uses { Console } { other::calc() }";
    let mut failures = Vec::new();
    for items in [
        "fn cb(x: u64) -> u64 uses { Console } { Console.print(x); x + 1 }
         fn apply(f: fn(u64) -> u64 uses { Console }) -> u64 uses { Console } { f(3) }
         pub fn calc() -> u64 uses { Console } { apply(cb) }",
        "fn cb(x: u64) -> u64 { x + 10 }
         fn apply(cb: fn(u64) -> u64) -> u64 { cb(3) }
         pub fn calc() -> u64 { apply(|x| x + 1) }",
        "fn cb(x: u64) -> u64 { x + 10 }
         pub fn calc() -> u64 { let cb = |x| x + 1; cb(3) }",
    ] {
        let other = format!("module other\n{items}");
        for args in ENGINES {
            let (out, _) = support::workspace(root, &[("other.ax", &other)], args, 0);
            if !out.trim_end().ends_with("=> 4") {
                failures.push(format!("{args:?}: {other}\n{out}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "expected 4 in every case\n{}",
        failures.join("\n")
    );
}

#[test]
fn renamed_tables_and_effects_match_the_callback_type_without_renaming_columns() {
    let ledger = "module ledger
        table Acc { amount: u64 }
        effect E { fn op(x: u64) -> u64; }
        fn amount(x: u64) -> u64 { x }
        fn record(x: u64) -> u64 uses { Acc, E } { Acc.insert(x); E.op(Acc.sum(amount)) }
        fn apply(f: fn(u64) -> u64 uses { Acc, E }) -> u64 uses { Acc, E } { f(3) }
        pub fn calc() -> u64 uses { Acc } { handle apply(record) with E { op(x) => x + 10, } }";
    let root = "module demo
        import ledger;
        table Acc { amount: u64 }
        effect E { fn op(x: u64) -> u64; }
        fn amount(x: u64) -> u64 { x + 1 }
        fn apply(x: u64) -> u64 { x + 2 }
        fn main() -> u64 uses { ledger__Acc } { ledger::calc() }";
    // The JIT does not support tables.
    let (out, _) = support::workspace(root, &[("ledger.ax", ledger)], &["run"], 0);
    assert!(out.trim_end().ends_with("=> 13"), "{out}");
}

#[test]
fn renamed_effects_match_the_uses_of_an_extern_function() {
    let log = "effect Log { fn put(x: u64) -> u64; }
        fn calc(x: u64) -> u64 uses { Log } { Log.put(x) }
        pub fn go(x: u64) -> u64 { handle calc(x) with Log { put(x) => x * 2, } }";
    let first = format!("module liba\n{log}");
    let second = format!("module libb\nextern fn labs(x: i64) -> i64 uses {{ Log }};\n{log}");
    let root = "module demo
        import liba;
        import libb;
        fn main() -> u64 { liba::go(1) + libb::go(2) }";
    let files = [("liba.ax", first.as_str()), ("libb.ax", &second)];
    let (out, _) = support::workspace(root, &files, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 6"), "{out}");
}

#[test]
fn user_table_methods_keep_their_own_signatures() {
    let items = "module demo
        struct Table { n: u64 }
        impl Table {
            fn len(self) -> i64 { I64.from_bits(self.n) - 10 }
            fn insert(self, a: u64, b: u64) -> u64 { self.n + a + b }
        }
        fn half<T>(x: T) -> T { x / 2 }";
    runs(
        &format!("{items} fn main() -> i64 {{ let t = new Table {{ n: 4 }}; half(t.len()) }}"),
        ENGINES,
        "-3",
    );
    runs(
        &format!("{items} fn main() -> u64 {{ let t = new Table {{ n: 4 }}; t.insert(2, 5) }}"),
        ENGINES,
        "11",
    );
}

#[test]
fn linking_preserves_calls_and_bindings_with_the_same_name() {
    let root = "module demo
        import other;
        fn size(v: Vec<u64>) -> u64 { 999 }
        fn main() -> u64 { other::go([1, 2]) }";
    let size = "fn size(v: Vec<u64>) -> u64 { v.len() }";
    let scalar = "fn size(x: u64) -> u64 { x + 100 }";
    for (helpers, body) in [
        (size, "let size = size(v); size * 10 + other::size(v)"),
        (scalar, "let size = |x| x + 20; size(2)"),
        (
            "fn size(x: u64) -> u64 { x + 100 }
          fn apply(size: fn(u64) -> u64) -> u64 { size(2) }",
            "apply(|x| x + 20)",
        ),
        (size, "let f = |size| size * 10 + other::size(v); f(2)"),
        (
            size,
            "let mut n = 0; for size in 2..3 { n = size * 10 + other::size(v); } n",
        ),
        (size, "match 2 { let size => size * 10 + other::size(v) }"),
    ] {
        let other = format!("module other\n{helpers}\npub fn go(v: Vec<u64>) -> u64 {{ {body} }}");
        runs(
            &format!("{other}\nfn main() -> u64 {{ go([1,2]) }}"),
            ENGINES,
            "22",
        );
        for args in ENGINES {
            let (out, _) = support::workspace(root, &[("other.ax", &other)], args, 0);
            assert!(out.trim_end().ends_with("=> 22"), "{args:?} {other}\n{out}");
        }
    }
}

fn runs_and_prints(source: &str, value: &str, printed: &str) {
    for args in ENGINES {
        let (out, _) = support::cli(source, args, 0);
        let (log, result) = out.trim_end().rsplit_once('\n').unwrap_or(("", &out));
        assert_eq!(log, printed, "{args:?}: {source}\n{out}");
        assert!(
            result.ends_with(&format!("=> {value}")),
            "{args:?}: {source}\n{out}"
        );
    }
}

#[test]
fn callback_results_are_inferred_in_dependency_order() {
    let compose = "fn comp<A, B, C>(g: fn(B) -> C, f: fn(A) -> B, a: A) -> C { g(f(a)) }";
    for (items, body, value) in [
        (compose, r#"comp(|s| Str.len(s), |n| f"{n}!", 12)"#, "3"),
        (
            compose,
            r#"Str.len(comp(|s| Str.concat(s, s), |n| f"{n}!", 12))"#,
            "6",
        ),
        (
            "fn comp<B, C>(g: fn(B) -> C, f: fn(u64) -> B) -> C { g(f(1)) }",
            r#"let p: u64 = comp(|s| Str.len(s), |n| f"{n}!"); p"#,
            "2",
        ),
        (
            "struct P { n: u64 } fn go<A>(g: fn(A) -> u64, f: fn(u64) -> A) -> u64 { g(f(1)) }",
            "go(|p| p.n, |x| new P { n: x + 3 })",
            "4",
        ),
    ] {
        runs(
            &format!("module demo\n{items}\nfn main() -> u64 {{ {body} }}"),
            ENGINES,
            value,
        );
    }
}

#[test]
fn callback_results_cannot_assume_the_callers_type_parameter() {
    let items = "fn go<A>(g: fn(A) -> str, f: fn(u64) -> A) -> str { g(f(1)) }
        fn main() -> u64 { Str.len(go(|a| a + 1, |n| n)) }";
    let error = rejects(items, "TYPE_MISMATCH", "main");
    assert!(error.contains("must return str, found u64"), "{error}");

    let items = r#"fn comp<A, B, C>(g: fn(B) -> C, f: fn(A) -> B, a: A) -> C { g(f(a)) }
        fn outer<C>(x: C) -> C { comp(|s| Str.len(s), |n| f"{n}!", 12) }
        fn main() -> u64 { Str.len(outer("abc")) }"#;
    let error = rejects(items, "RETURN_TYPE_MISMATCH", "outer");
    assert!(
        error.contains("return type C") && error.contains("u64"),
        "{error}"
    );
}

#[test]
fn generic_calls_keep_the_result_type_of_a_named_callback() {
    let convert = "module demo\nfn conv<T, U>(x: T, f: fn(T) -> U) -> U { f(x) }";
    let signed = "fn half<T>(x: T) -> T { x / 2 }
        fn neg(x: u64) -> i64 { I64.from_bits(x) - 10 }
        fn main() -> i64 { half(conv(4, neg)) }";
    runs(&format!("{convert}\n{signed}"), ENGINES, "-3");
    let text = r#"fn name(x: u64) -> str { if x > 3 { "big" } else { "small" } }
        fn main() -> u64 uses { Console } { Console.print(conv(1, name)); 0 }"#;
    runs_and_prints(&format!("{convert}\n{text}"), "0", "small");
}

#[test]
fn a_projected_field_determines_the_callback_result_type() {
    let items = "module demo
        struct P { n: i64, s: str }
        fn half<T>(x: T) -> T { x / 2 }
        fn ap<T, U>(x: T, f: fn(T) -> U) -> U { f(x) }";
    for (ty, body, value) in [
        ("i64", "half(ap(p, |q| q.n))", "-3"),
        ("u64", "Str.len(ap(p, |q| q.s))", "3"),
        (
            "u64",
            r#"let o = new Option<P>.Some { value: p }; Str.len(o.map(|q| q.s).unwrap_or(""))"#,
            "3",
        ),
    ] {
        let source = format!(
            r#"{items}
            fn main() -> {ty} {{ let p = new P {{ n: -6, s: "abc" }}; {body} }}"#
        );
        runs(&source, ENGINES, value);
    }
}

#[test]
fn callbacks_read_compact_elements_as_full_width_numbers() {
    let bytes = "module demo
        fn each<T>(v: Vec<T>, f: fn(T) -> u64) -> u64 {
            let mut t = 0; for x in v { t += f(x); } t
        }
        fn inc(x: u64) -> u64 { x + 1 }";
    for step in ["|x| x + 1", "inc"] {
        let source = format!(
            "{bytes}
            fn main() -> u64 {{ let mut v = Vec.new_u8(); v.push(200); each(v, {step}) }}"
        );
        runs(&source, ENGINES, "201");
    }
    let floats = "module demo
        fn each<T>(v: Vec<T>, f: fn(T) -> f64) -> f64 {
            let mut t = 0.0; for x in v { t += f(x); } t
        }
        fn main() -> u64 {
            let mut v = Vec.new_f32(); v.push(2.5);
            if each(v, |x| x + 1.0) == 3.5 { 1 } else { 0 }
        }";
    runs(floats, ENGINES, "1");
}

#[test]
fn callback_parameters_must_match_even_when_results_agree() {
    let concrete = "fn go(f: fn(u64) -> u64, a: u64) -> u64 { f(a) }";
    for go in [concrete, "fn go<A>(f: fn(A) -> u64, a: A) -> u64 { f(a) }"] {
        let items = format!(
            "{go}
            fn show(s: str) -> u64 {{ Str.len(s) }}
            fn main() -> u64 {{ go(show, 5) }}"
        );
        let error = rejects(&items, "TYPE_MISMATCH", "main");
        assert!(error.contains("show") && error.contains("str"), "{error}");
    }
    let forwarded = format!("{concrete} fn mid(g: fn(str) -> u64) -> u64 {{ go(g, 5) }}");
    rejects(&forwarded, "TYPE_MISMATCH", "mid");
}

#[test]
fn each_call_checks_the_closure_with_its_actual_arguments() {
    for items in [
        "fn f(v: Vec<u64>, mut out: Vec<Vec<u64>>) { let keep = |w| out.push(w); keep(v); }",
        "fn f(v: Vec<u64>) { let keep = |x| [x]; keep(1); keep(v); }",
        "fn f(v: Vec<u64>) { let keep = |x| [x]; let nested = |x| keep(x); nested(1); nested(v); }",
    ] {
        rejects(items, "MVS_MOVE_FROM_BORROW", "f");
    }
    for items in [
        r#"fn go(f: fn(str) -> u64) -> u64 { f("ab") } fn f() -> u64 { let g = |x| x + 1; go(g) }"#,
        "fn go(f: fn(u64) -> str) -> str { f(5) } fn f() -> str { let g = |x| x + 1; go(g) }",
    ] {
        rejects(items, "TYPE_MISMATCH", "f");
    }
    runs(
        "module demo
        fn f(v: Vec<u64>) -> u64 { let g = |x| 1; let h = |x| g(x); h(3) + h(v) }
        fn main() -> u64 { f([1]) }",
        ENGINES,
        "2",
    );
}

#[test]
fn discarding_a_local_closures_result_runs_drop() {
    let body = "let c = |x| mk(); c(7); 1";
    let items = format!("{GUARD} fn f() -> u64 {{ {body} }}");
    let error = rejects(&items, "UNDECLARED_EFFECT", "f");
    assert!(error.contains("Console"), "{error}");
    let source = format!("module demo\n{GUARD} fn main() -> u64 uses {{ Console }} {{ {body} }}");
    runs_and_prints(&source, "1", "3");
}

#[test]
fn a_branch_selected_closure_can_take_a_number_but_not_a_borrowed_container() {
    let items = "fn f(v: Vec<u64>, mut out: Vec<Vec<u64>>, c: bool) {
        let same = if c { |w| w } else { |w| w }; out.push(same(v));
    }";
    rejects(items, "CALLBACK_EFFECT", "f");
    // The JIT cannot lower a closure returned by an if expression.
    runs(
        "module demo
        fn f(c: bool) -> u64 { let g = if c { |x| x + 1 } else { |x| x + 2 }; g(1) }
        fn main() -> u64 { f(true) * 10 + f(false) }",
        INTERPRETER,
        "23",
    );
}

#[test]
fn contracts_check_the_closure_they_actually_call() {
    for (setup, condition) in [
        ("let g = |x| Clock.now_ns() > x;", "g(i)"),
        (
            "let g = |x| if true { v.push(x); true } else { false };",
            "g(i)",
        ),
        (
            "",
            "if true { let keep = |w| if true { let mut rows = Vec<Vec<u64>>.new(); rows.push(w); true } else { false }; keep(v) } else { true }",
        ),
    ] {
        let items = format!(
            "fn g(x: u64) -> bool {{ true }}
            fn f() -> u64 {{
                let mut v = [1, 2]; {setup} let mut i = 0;
                while i < 2 invariant {{ {condition} }} {{ i += 1; }} i
            }}"
        );
        rejects(&items, "CONTRACT_EFFECT", "f");
    }
    // A loop invariant calling a local closure needs simulation.
    runs(
        "module demo
        fn g(x: u64) -> bool { false }
        fn main() -> u64 { let g = |x| x <= 2; let mut i = 0;
            while i < 2 invariant { g(i) } { i += 1; } i }",
        INTERPRETER,
        "2",
    );
}

#[test]
fn local_callables_hide_the_effects_and_types_of_global_names() {
    for (function, effect) in [
        (
            "fn f(g: fn(u64) -> u64 uses { Console }) -> u64 { g(1) }",
            "Console",
        ),
        (
            "fn f() -> u64 { let g = |x| Clock.now_ns(); g(1) }",
            "Clock",
        ),
        (
            "fn f() -> u64 { let g = |x| Rand.next_u64(); g(1) }",
            "Rand",
        ),
    ] {
        let items = format!("fn g(x: u64) -> u64 {{ x }} {function}");
        let error = rejects(&items, "UNDECLARED_EFFECT", "f");
        assert!(error.contains(effect), "{error}");
    }
    let items = "fn g(x: u64) {}
        fn apply(step: fn(u64) -> u64) -> u64 { step(1) }
        fn f() -> u64 {
            let mut v = [1]; let g = |x| v.push(x);
            apply(|x| if true { g(x); x } else { 0 })
        }";
    rejects(items, "CALLBACK_EFFECT", "f");
    for (items, value) in [
        (
            "fn g(s: str) -> str { s } fn main() -> u64 { let g = |x| x + 1; g(1) }",
            "2",
        ),
        (
            "extern fn abs(x: i64) -> i64; fn main() -> u64 { let abs = |x| x + 1; abs(1) }",
            "2",
        ),
        (
            "fn step(take v: Vec<u64>) -> u64 { v.len() }
          fn ap(step: fn(Vec<u64>) -> u64, v: Vec<u64>) -> u64 { step(v) }
          fn main() -> u64 { ap(|w| w.len() + 10, [1]) }",
            "11",
        ),
    ] {
        runs(&format!("module demo\n{items}"), ENGINES, value);
    }
}

#[test]
fn handlers_and_server_blocks_preserve_borrows() {
    let effect = "effect E { fn op(x: u64) -> u64; }";
    rejects_a_second_name(
        |value| {
            format!(
                "{effect} fn f(v: Vec<u64>) {{ let mut w = handle {value} with E {{ op(x) => x, }}; w.push(1); }}"
            )
        },
        "v",
    );
    for (function, code) in [
        (
            "fn f(v: Vec<u64>) -> Vec<u64> { handle v with E { op(x) => x, } }",
            "MVS_BORROW_ESCAPE_RETURN",
        ),
        (
            "fn f(v: Vec<u64>) { let mut r = Vec<Vec<u64>>.new(); r.push(handle v with E { op(x) => x, }); }",
            "MVS_MOVE_FROM_BORROW",
        ),
        (
            "fn f(v: Vec<u64>) uses { Net } { let mut w = @server { v }; w.push(1); }",
            "MVS_BORROW_ESCAPE_RETURN",
        ),
    ] {
        rejects(&format!("{effect} {function}"), code, "f");
    }
    let change = "effect E { fn op(v: Vec<u64>) -> u64; }
        fn f(v: Vec<u64>) -> u64 {
            handle E.op(v) with E {
                op(w) => if true { let mut x = §; x.push(1); 1 } else { 0 },
            }
        }";
    rejects_a_second_name(|value| change.replace('§', value), "w");
    let escape = "effect E { fn id(v: Vec<u64>) -> Vec<u64>; }
        fn g(v: Vec<u64>) uses { E } { let mut w = E.id(v); w.push(1); }
        fn f(v: Vec<u64>) { handle g(v) with E { id(x) => x, }; }";
    rejects(escape, "MVS_BORROW_ESCAPE_RETURN", "f");
}

#[test]
fn a_transferred_guard_drops_once_after_the_recipient_uses_it() {
    for (items, effects, receive) in [
        (
            "effect E { fn op(x: u64) -> u64; }
          fn f() -> G { handle mk() with E { op(x) => x, } }",
            "Console",
            "let x = f();",
        ),
        (
            "effect E { fn make() -> G; }
          fn g() -> G uses { E } { E.make() }
          fn f() -> G { handle g() with E { make() => mk(), } }",
            "Console",
            "let x = f();",
        ),
        (
            "fn f() -> G uses { Net } { @server { mk() } }",
            "Console, Net",
            "let x = f();",
        ),
        (
            "fn f(c: Channel<G>) uses { Task } { c.send(take mk()); }",
            "Console, Task",
            "let c = Channel<G>.new(); f(c); let x = c.recv();",
        ),
    ] {
        let source = format!(
            r#"module demo
            {GUARD} {items}
            fn main() -> u64 uses {{ {effects} }} {{ {receive} Console.print("end"); x.n }}"#
        );
        runs_and_prints(&source, "3", "end\n3");
    }
}

#[test]
fn map_values_copy_plain_elements_but_not_nested_containers() {
    let main = "fn main() -> u64 { let mut m = Map.new(); m.set(1, 9); m.set(2, 4); f(m) }";
    for (helpers, body, value) in [
        ("", "let mut vs = m.values(); vs.sort(); vs[0]", "4"),
        (
            "",
            "let mut vs = m.values(); vs[0] = 100; m.get(1) * 10 + m.get(2)",
            "94",
        ),
        ("", "let mut n = 0; for x in m.values() { n += x; } n", "13"),
        (
            "fn grow(mut v: Vec<u64>) -> u64 { v.push(1); v.len() }",
            "grow(mut m.values())",
            "3",
        ),
        (
            "fn eat(take v: Vec<u64>) -> u64 { v.len() }",
            "eat(take m.values())",
            "2",
        ),
        (
            "fn copy(m: Map) -> Vec<u64> { m.values() }",
            "copy(m).len()",
            "2",
        ),
        (
            "struct B { v: Vec<u64> }",
            "let b = new B { v: m.values() }; b.v.len()",
            "2",
        ),
        (
            "fn ap(s: fn(u64) -> u64) -> u64 { s(1) }",
            "ap(|x| if true { let mut vs = m.values(); vs.push(x); vs.len() } else { 0 })",
            "3",
        ),
    ] {
        let source = format!("module demo\n{helpers} fn f(m: Map) -> u64 {{ {body} }} {main}");
        runs(&source, ENGINES, value);
    }
    let items = "fn f(m: Map<u64, Vec<u64>>) { let mut rows = m.values(); }";
    rejects(items, "MVS_IMMUTABLE_BORROW_AS_MUT", "f");
    let strings = r#"module demo
        fn f(m: Map<u64, str>) -> u64 { let mut vs = m.values(); vs.push("x"); vs.len() }
        fn main() -> u64 { let mut m = Map<u64, str>.new(); m.set(1, "a"); f(m) + m.len() }"#;
    runs(strings, ENGINES, "3");
    let field = "module demo
        struct S { m: Map }
        fn f(s: S) -> u64 { let mut v = s.m.values(); v.reverse(); v.wrapping_sum() }
        fn main() -> u64 { let mut m = Map.new(); m.set(1, 7); m.set(2, 3); f(new S { m: m }) }";
    runs(field, ENGINES, "10");
    // The JIT cannot lower Vec<Vec<u64>>.new or prove the block in this precondition.
    for function in [
        "fn f(m: Map) -> u64 { let mut r = Vec<Vec<u64>>.new(); r.push(m.values()); r.len() }",
        "fn f(m: Map) -> u64 requires { if true { let mut vs = m.values(); vs.sort(); vs.len() > 0 } else { false } } { m.len() }",
    ] {
        let source = format!(
            "module demo\n{function} fn main() -> u64 {{ let mut m = Map.new(); m.set(1, 7); f(m) }}"
        );
        runs(&source, INTERPRETER, "1");
    }
}

#[test]
fn generic_drop_effects_follow_only_owned_type_arguments() {
    for (items, body, value) in [
        (
            "fn option() -> Option<G> { new Option<G>.Some { value: mk() } }
             fn f(o: Option<G>) -> u64 { o.map(|g| g.n).unwrap_or(0) }",
            "let o = option(); f(o) + f(o)",
            "6",
        ),
        (
            "fn ap<T>(x: T, step: fn(T) -> u64) -> u64 { step(x) }
          fn f(g: G) -> u64 { ap(g, |h| h.n) }",
            "let g = mk(); f(g)",
            "3",
        ),
        (
            "fn ap<T>(x: T, mut v: Vec<u64>) -> u64 { v.push(1); v.len() }
          fn f(g: G) -> u64 { let mut v = [1]; ap(g, mut v) }",
            "let g = mk(); f(g)",
            "2",
        ),
    ] {
        let source = format!(
            "module demo\n{GUARD} {items} fn main() -> u64 uses {{ Console }} {{ {body} }}"
        );
        runs_and_prints(&source, value, "3");
    }
    for (items, body, value, owns_vector) in [
        (
            "fn ap<T>(take x: T) -> u64 { 1 }",
            "ap(take mk())",
            "1",
            false,
        ),
        (
            "fn ap<T>(f: fn(u64) -> T) -> u64 { f(1); 1 }",
            "ap(|x| mk())",
            "1",
            false,
        ),
        (
            "fn ap<T>(mut v: Vec<T>) -> u64 { v.len() }",
            "let mut v = Vec<G>.new(); ap(mut v)",
            "0",
            true,
        ),
    ] {
        let program = |uses: &str| format!("{GUARD} {items} fn main() -> u64 {uses} {{ {body} }}");
        let errors = refused(
            &format!("module demo\n{}", program("")),
            "UNDECLARED_EFFECT",
        );
        let mut diagnostics = errors.lines().filter(|line| line.contains("✗ ["));
        // Owning the vector also requires Console for dropping its elements.
        if owns_vector {
            let drop = diagnostics.next().unwrap();
            assert!(
                drop.contains("[UNDECLARED_EFFECT]")
                    && drop.contains(": main —")
                    && drop.contains("Console"),
                "{errors}"
            );
        }
        let error = diagnostics.next().unwrap();
        assert!(
            diagnostics.next().is_none()
                && error.contains("[UNDECLARED_EFFECT]")
                && error.contains(": main —"),
            "{errors}"
        );
        assert!(
            error.contains("calling 'ap'") && error.contains("Console"),
            "{error}"
        );
        let source = format!("module demo\n{}", program("uses { Console }"));
        runs(&source, engines::ALL, value);
    }
}

/// A `test` block has no `uses`, and is no function that another one can call.
#[test]
fn a_test_block_can_have_every_effect() {
    let source = "module demo
        fn twice(k: u64) -> u64 uses { Task } {
            let c = Channel<u64>.new(); spawn { c.send(k * 2); } c.recv()
        }
        test \"tasks\" { assert(twice(3) == 6); Console.print(Clock.now_ms() > 0); }";
    support::cli(source, &["test"], 0);
}

#[test]
fn mutable_receivers_can_read_values_but_not_share_containers_with_arguments() {
    let counter = "module demo
        struct B { n: u64 }
        impl B { fn add(mut self, x: u64) { self.n += x; } }";
    let branch = "b.add(if b.n > 1 { b.n } else { 0 });";
    let matched = "b.add(match b.n { 0 => 1, let k => k });";
    for (calls, value) in [
        (branch, "4"),
        (matched, "4"),
        (&format!("{branch} {matched}"), "8"),
    ] {
        let source =
            format!("{counter} fn main() -> u64 {{ let mut b = new B {{ n: 2 }}; {calls} b.n }}");
        runs(&source, ENGINES, value);
    }
    let text = r#"module demo
        struct B { s: str, n: u64 }
        impl B { fn add(mut self, x: str) { self.n += Str.len(x); } }
        fn main() -> u64 {
            let mut b = new B { s: "abc", n: 2 };
            b.add(b.s); b.add(if b.n > 1 { b.s } else { "" }); b.n
        }"#;
    runs(text, ENGINES, "8");
    let shared = "module demo
        struct B { v: Vec<u64> }
        impl B { fn add(mut self, x: Vec<u64>) { self.v.push(x.len()); } }
        fn main() -> u64 {
            let mut b = new B { v: [1] }; b.add(if b.v.len() > 0 { b.v } else { [2] }); b.v.len()
        }";
    let out = refused(shared, "MVS_ALIASING_VIOLATION");
    assert!(out.contains("main — mutable aliasing violation"), "{out}");
}
