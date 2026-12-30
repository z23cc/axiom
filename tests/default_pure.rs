#[path = "support/engines.rs"]
mod engines;
mod support;

use engines::{refused, runs, ENGINES};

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

#[test]
fn a_borrow_stays_read_only_through_other_names_and_elements() {
    for items in [
        "fn f(v: Vec) { let mut w = v; w.push(1); }",
        "fn f(v: Vec) { let mut w = Vec.new(); w = v; w.push(1); }",
        "fn f(v: Vec<Vec>) { v[0].push(1); }",
        "fn f(v: Vec<Vec>) { v.get(0).push(1); }",
        "fn grow(mut x: Vec) { x.push(1); } fn f(v: Vec<Vec>) { grow(mut v[0]); }",
        "fn f(v: Vec<Vec>) { for row in v { let mut w = row; w.push(1); } }",
        "fn f(v: Option<Vec>) { v.map(|row| if true { let mut w = row; w.push(1); 1 } else { 0 }); }",
        "fn f(v: Result<Vec, u64>) { v.map(|row| if true { let mut w = row; w.push(1); 1 } else { 0 }); }",
        "fn f(v: Vec) { v.map(|n| if true { let mut w = v; w.push(n); n } else { 0 }); }",
        "fn f(v: Vec) { v.filter(|n| if true { let mut w = v; w.push(n); true } else { false }); }",
        "fn f(m: Map<u64, Vec>) { let mut w = m.get(1); w.push(1); }",
        "fn f(m: Map<u64, Vec>, d: Vec) { let mut w = m.get_or(1, d); w.push(1); }",
        "fn f(d: Vec) { let m = Map<u64, Vec>.new(); let mut w = m.get_or(1, d); w.push(1); }",
        "fn f(t: Tensor) { let mut w = t; w.set(0, 0, 5.0); }",
        r#"fn f(b: StrBuf) { let mut w = b; w.push_str("x"); }"#,
    ] {
        rejects(items, "MVS_IMMUTABLE_BORROW_AS_MUT", "f");
    }
}

#[test]
fn containers_cannot_keep_borrowed_storage() {
    for items in [
        "fn f(v: Vec) { let mut rows = Vec<Vec>.new(); rows.push(v); }",
        "fn f(v: Vec) { let mut m = Map<u64, Vec>.new(); m.set(1, v); }",
        "table T { values: Vec } fn f(v: Vec) uses { T } { T.insert(v); }",
        "table T { values: Vec } fn f(v: Vec, k: Key<T>) uses { T } { T[k].values = v; }",
        "struct B { values: Vec } fn f(v: Vec) { let b = B { values: v }; }",
        "fn f(v: Vec) { let rows: Vec<Vec> = [v]; }",
        "struct B { values: Vec } fn f(b: B) { let rows = [b]; }",
    ] {
        rejects(items, "MVS_MOVE_FROM_BORROW", "f");
    }
}

#[test]
fn a_mutable_receiver_cannot_share_storage_with_an_argument() {
    let buffer = "struct B { v: Vec }
        impl B {
            fn add(mut self, v: Vec) { self.v.push(v.len()); }
            fn merge(mut self, b: B) { self.v.push(b.v.len()); }
        }";
    for call in ["b.add(b.v)", "b.merge(b)"] {
        let items = format!("{buffer} fn f(mut b: B) {{ {call}; }}");
        rejects(&items, "MVS_ALIASING_VIOLATION", "f");
    }
}

#[test]
fn a_function_can_change_copies_owned_values_and_mutable_arguments() {
    for (items, value) in [
        ("fn f(v: Vec) { let mut w = v.slice(0, v.len()); w.push(1); w.set(0, 9); }
          fn main() -> u64 { let v = [1, 2]; f(v); v.len() * 10 + v[0] }", "21"),
        ("struct C { n: u64 } impl C { fn bump(mut self) { self.n += 1; } }
          fn f(c: C) -> u64 { let mut d = c; d.bump(); d.n }
          fn main() -> u64 { let c = C { n: 1 }; let r = f(c); c.n * 10 + r }", "12"),
        ("fn grow(mut v: Vec) { let mut w = v; w.push(1); }
          fn main() -> u64 { let mut v = [1]; grow(mut v); v.len() }", "2"),
        ("struct B { v: Vec } fn own(take v: Vec) -> u64 { let mut b = B { v: v }; b.v.push(3); b.v.len() }
          fn main() -> u64 { let v = [1, 2]; own(take v) }", "3"),
    ] {
        runs(&format!("module demo\n{items}"), ENGINES, value);
    }
}

// The JIT cannot lower Vec<Vec>.new, cs.get, or closures produced by if and match.
#[test]
fn nested_locals_copies_and_selected_closures_run_in_the_interpreter() {
    for (items, value) in [
        ("fn main() -> u64 { let mut vs = Vec<Vec>.new(); let v = [1, 2]; vs.push(take v);
          vs[0].push(3); let mut x = vs.get(0); x.push(4); for row in vs { let mut y = row; y.push(5); } vs[0].len() }", "5"),
        ("struct C { n: u64 } impl C { fn bump(mut self) { self.n += 1; } }
          fn f(cs: Vec<C>) { cs[0].bump(); }
          fn main() -> u64 { let mut cs = Vec<C>.new(); cs.push(C { n: 1 }); f(cs); cs[0].n }", "1"),
        ("fn main() -> u64 { let c = if true { |x| x + 1 } else { |x| x + 2 }; c(1) }", "2"),
        ("fn main() -> u64 { let c = match 3 { 3 => |x| x + 1, _ => |x| x + 2 }; c(1) }", "2"),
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
        "let o = Option<u64>.Some { value: 1 }; o.map(stamp);",
        "let r = Result<u64, u64>.Ok { value: 1 }; r.map(|x| Clock.now_ns());",
        "let r = Result<u64, u64>.Err { error: 1 }; r.map_err(|x| Clock.now_ns());",
        "apply(stamp);",
        "apply(|x| Clock.now_ns());",
        "let g = |x| Clock.now_ns(); apply(g);",
        "let mut w = [0]; v.map(|x| if true { w.push(x); x } else { 0 });",
        "let mut p = P { n: 0 }; v.map(|x| if true { p.n = x; x } else { 0 });",
        "let mut n = 0; apply(|x| if true { n = x; n } else { 0 });",
    ] {
        let items = format!("{helpers} fn f() uses {{ Clock }} {{ let v = [1, 2]; {body} }}");
        rejects(&items, "CALLBACK_EFFECT", "f");
    }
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
            "fn size({mode} v: Vec) -> u64 {{ v.len() }}
             fn apply(v: Vec, step: fn(Vec) -> u64) -> u64 {{ step(v) }}
             fn f(v: Vec) -> u64 {{ apply(v, size) }}"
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
        ("apply(|x| if true { Console.print(x); x + 1 } else { 0 })", "5"),
        ("let f = |x| show(x); f(2)", "3"),
        ("let mut v = Vec.new(); let f = |x| v.push(x); f(1); f(2); v.len()", "2"),
        ("let n = 10; let v = [1, 2, 3]; v.filter(|x| x > 1).map(|x| x + n).fold(0, |a, x| a + x)", "25"),
        ("let o = Option<u64>.Some { value: 3 }; o.map(inc).unwrap_or(0)", "4"),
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
    fn mk() -> G { G { n: 3 } }";

#[test]
fn dropping_a_temporary_requires_the_drop_effect() {
    let helpers = "fn read(g: G) -> u64 { g.n }
        struct Builder { n: u64 }
        impl Builder { fn build(self) -> G { G { n: self.n } } }
        fn start() -> Builder { Builder { n: 3 } }";
    for body in [
        "mk(); 0",
        "read(mk())",
        "mk().n",
        "mk().read()",
        "start().build().read()",
        "G { n: 4 }; 0",
        "read(G { n: 4 })",
        "match mk() { g => g.n }",
        "if mk().read() == 3 { 1 } else { 0 }",
        "let g = mk(); g.n",
    ] {
        let items = format!("{GUARD} {helpers} fn f() -> u64 {{ {body} }}");
        let error = rejects(&items, "UNDECLARED_EFFECT", "f");
        assert!(error.contains("Console"), "{error}");
    }
    let items = format!(
        "{GUARD} fn o() -> Option<G> {{ Option<G>.Some {{ value: mk() }} }}
        fn f() -> Option<u64> {{ o()?; Option<u64>.Some {{ value: 1 }} }}"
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
            "fn f() -> G { if true { return mk(); } G { n: 1 } }",
            "let g = f(); g.n",
        ),
        (
            "struct W { g: G } fn f() -> W { W { g: mk() } }",
            "let w = f(); w.g.n",
        ),
        (
            "fn f() -> Option<G> { Option<G>.Some { value: mk() } }",
            "match f() { Option<G>.Some(g) => g.value.n, Option<G>.None => 0 }",
        ),
        (
            "fn id(take g: G) -> G uses { Console } { g }",
            "let g = id(take mk()); g.n",
        ),
        (
            "fn o() -> Option<G> { Option<G>.Some { value: mk() } }
             fn f() -> Option<G> { Option<G>.Some { value: o()? } }",
            "match f() { Option<G>.Some(g) => g.value.n, Option<G>.None => 0 }",
        ),
        (
            "fn r() -> Result<u64, G> { Result<u64, G>.Err { error: mk() } }
             fn f() -> Result<u64, G> { let v = r()?; Result<u64, G>.Ok { value: v } }",
            "match f() { Result<u64, G>.Ok(v) => v.value, Result<u64, G>.Err(e) => e.error.n }",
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
            error.contains(&format!("{name}__G")) && error.contains("Console"),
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
