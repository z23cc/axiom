//! Observe each use and drop against the statement or return that owns it.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::{refused, ALL};
use support::cli;

const RESOURCE: &str = r#"module timing
struct R { id: u64 }
impl Drop for R { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
fn make(n: u64) -> R uses { Console } { Console.print("make", n); new R { id: n } }
fn read(r: R) -> u64 uses { Console } { Console.print("use", r.id); r.id }
fn mark(n: u64) uses { Console } { Console.print("mark", n); }
"#;

fn trace(items: &str, body: &str, events: &[&str], result: u64) {
    let source = format!("{RESOURCE}{items}\nfn main() -> u64 uses {{ Console }} {{ {body} }}");
    for args in ALL {
        let (out, _) = cli(&source, args, 0);
        let found: Vec<_> = out
            .lines()
            .filter(|line| {
                matches!(
                    line.split_once(' '),
                    Some(("make" | "use" | "drop" | "mark", _))
                )
            })
            .collect();
        assert_eq!(found, events, "{args:?}: {source}\n{out}");
        assert!(
            out.trim_end().ends_with(&format!(" {result}")),
            "{args:?}: {source}\n{out}"
        );
    }
}

const MAP: &str = "let mut m = Map<u64, R>.new(); m.set(1, make(1));";
const VEC: &str = "let mut v = Vec<R>.new(); v.push(make(1));";

fn native_recursion(decl: &str, tail: &str, start: &str, expected: &str) {
    let source = format!(
        "{decl} -> u64 {{
        if n == 0 {{ return acc; }}
        let v = [n, n + 1];
        let s = v.get(0) & 1;
        {tail}
    }}
    fn main() -> u64 {{ {start} }}"
    );
    for &args in ALL {
        if args != ["run"] {
            engines::runs(&source, &[args], expected);
        }
    }
}

#[test]
fn scalar_recursion_with_a_plain_vector_stays_a_native_tail_call() {
    native_recursion(
        "fn go(n: u64, acc: u64)",
        "go(n - 1, acc + s)",
        "go(1000000, 0)",
        "500000",
    );
}

#[test]
fn native_recursion_with_a_nested_call_argument() {
    native_recursion(
        "fn step(a: u64) -> u64 { a + 1 }
         fn go(n: u64, acc: u64)",
        "go(n - 1, step(acc))",
        "go(1000000, 0)",
        "1000000",
    );
}

#[test]
fn native_recursion_with_a_string_parameter() {
    native_recursion(
        "fn go(t: str, n: u64, acc: u64)",
        "go(t, n - 1, acc + s)",
        r#"go("abc", 1000000, 0)"#,
        "500000",
    );
}

#[test]
fn any_text_outlives_owners_whose_drop_frees_no_text() {
    for owner in [
        "",
        "let w = [[n]];",
        "let mut m = Map<u64, Vec<u64>>.new(); m.set(1, [n]);",
        "let h = new H { v: [n], t: \"x\" };",
        "let w = [\"x\"];",
    ] {
        native_recursion(
            "struct H { v: Vec<u64>, t: str }
             fn go(t: str, n: u64, acc: u64)",
            &format!(
                r#"{owner} let next = if s == 1 {{ "a" }} else {{ "bcd" }};
                   go(next, n - 1, acc + t.len())"#
            ),
            r#"go("ab", 1000000, 0)"#,
            "2000001",
        );
    }
}

#[test]
fn chosen_and_new_text_outlives_owners_whose_drop_frees_text() {
    for next in [
        r#"if s == 1 { "a" } else { "bcd" }"#,
        r#"match s { 1 => "a", _ => if n == 0 { t } else { "bcd" } }"#,
        r#"if s == 1 { f"{s}" } else { f"{s}{s}{s}" }"#,
    ] {
        native_recursion(
            "fn go(t: str, n: u64, acc: u64)",
            &format!(
                r#"let mut b = StrBuf.new(); b.push_str("x");
                   let mut m = Map<str, u64>.new(); m.set("x", n);
                   go({next}, n - 1, acc + t.len())"#
            ),
            r#"go("ab", 1000000, 0)"#,
            "2000001",
        );
    }
}

#[test]
fn text_from_an_ended_vector_or_map_is_still_there() {
    let source = r#"
        struct T { t: str, n: u64 }
        fn text(end: str) -> str { Str.concat("ab", end) }
        fn read(t: str) -> u64 {
            let v = [9, 9, 9, 9];
            let other = Str.concat("xy", if v.len() == 4 { "z" } else { "" });
            if Str.eq(t, "ab7") { other.len() } else { 100 }
        }
        fn elem() -> u64 { let v = [text("7")]; read(v.get(0)) }
        fn field() -> u64 {
            let mut m = Map<u64, T>.new();
            m.set(1, new T { t: text("7"), n: 1 });
            let t = m.get(1).t;
            read(if m.len() == 1 { t } else { "" })
        }
        fn main() -> u64 { elem() + field() + elem() }"#;
    engines::runs(source, ALL, "9");
    engines::wasm_gives(source, 9);
}

#[test]
fn a_final_call_still_sees_an_owner_whose_drop_can_free_its_text() {
    // A string literal survives even an early drop. Observe the owner itself.
    const KEYS: &str = r#"let mut m = Map<str, u64>.new(); m.set("abc", 1); let keys = m.keys();"#;
    const TEXT: &str = r#"let mut b = StrBuf.new(); b.push_str("abc"); let n = b.len();"#;
    for (owner, arg, expected) in [
        (KEYS, "keys.get(0)", "23"),
        (TEXT, "b.as_str()", "13"),
        (TEXT, r#"if n == 3 { b.as_str() } else { "x" }"#, "13"),
        (
            TEXT,
            r#"match Some(b.as_str()) { Some(t) => t, None => "x" }"#,
            "13",
        ),
        (TEXT, r#"f"{b.as_str()}""#, "13"),
    ] {
        let body = format!("{owner} observe({arg}, before)");
        let source = format!(
            "fn observe(t: str, before: u64) -> u64 uses {{ Mem }} {{
                t.len() + 10 * (Mem.live_allocs() - before)
            }}
            fn main() -> u64 uses {{ Mem }} {{ let before = Mem.live_allocs(); {body} }}"
        );
        engines::runs(&source, ALL, expected);
    }
}

#[test]
fn native_recursion_with_a_plain_struct_parameter() {
    native_recursion(
        "struct C { a: u64, b: u64 }
         fn go(c: C, n: u64, acc: u64)",
        "go(c, n - 1, acc + s)",
        "go(new C { a: 1, b: 2 }, 1000000, 0)",
        "500000",
    );
}

#[test]
fn native_recursion_with_a_conditional_argument() {
    native_recursion(
        "fn go(n: u64, acc: u64)",
        "go(n - 1, if s == 1 { acc + 1 } else { acc })",
        "go(1000000, 0)",
        "500000",
    );
}

#[test]
fn a_scalar_final_call_runs_before_the_vector_drops_its_resources() {
    trace(
        r#"fn last(n: u64) -> u64 uses { Console } { Console.print("use", n); n }"#,
        &format!("{VEC} mark(7); last(7)"),
        &["make 1", "mark 7", "use 7", "drop 1"],
        7,
    );
}

#[test]
fn the_return_call_reads_the_element_before_its_owner_drops_it() {
    let order = ["make 1", "use 1", "drop 1"];
    for tail in [
        "read(x)",
        "return read(x);",
        "if m.len() == 1 { read(x) } else { 0 }",
    ] {
        trace("", &format!("{MAP} let x = m.get(1); {tail}"), &order, 1);
    }
    trace(
        "fn last(take m: Map<u64, R>) -> u64 uses { Console } { let x = m.get(1); read(x) }",
        &format!("{MAP} last(take m)"),
        &order,
        1,
    );
    trace(
        "impl R { fn seen(self) -> u64 uses { Console } { read(self) } }",
        &format!("{MAP} let x = m.get(1); x.seen()"),
        &order,
        1,
    );
    trace("", &format!("{VEC} let x = v.get(0); read(x)"), &order, 1);
}

#[test]
fn discarded_blocks_drop_the_selected_value_before_the_next_statement() {
    trace(
        "",
        "if true { make(1) } else { make(9) };
         mark(1);
         if false { make(9) } else { if true { make(2) } }
         mark(2);
         arena { make(3) }
         mark(3);
         0",
        &[
            "make 1", "drop 1", "mark 1", "make 2", "drop 2", "mark 2", "make 3", "drop 3",
            "mark 3",
        ],
        0,
    );
}

#[test]
fn loop_tails_die_each_iteration_and_jumps_skip_them() {
    trace(
        "",
        "for i in 0..5 {
             if i == 1 { continue; }
             if i == 3 { break; }
             if i < 4 { make(i) }
         }
         for n in [3, 4] { make(n) }
         let mut j = 4;
         while j < 6 { j += 1; make(j) }
         mark(7);
         0",
        &[
            "make 0", "drop 0", "make 2", "drop 2", "make 3", "drop 3", "make 4", "drop 4",
            "make 5", "drop 5", "make 6", "drop 6", "mark 7",
        ],
        0,
    );
}

#[test]
fn a_borrowed_tail_and_a_bound_result_stay_with_their_owners() {
    trace(
        "",
        &format!(
            "{MAP}
            if m.len() == 1 {{ m.get(1) }} else {{ m.get(2) }};
            let kept = if m.len() == 1 {{ make(2) }} else {{ make(3) }};
            mark(7);
            read(kept)"
        ),
        &["make 1", "make 2", "mark 7", "use 2", "drop 2", "drop 1"],
        2,
    );
}

#[test]
fn take_self_transfers_the_only_drop_to_the_method() {
    let finish = "impl R { fn finish(take self) -> u64 uses { Console } { read(self) } }";
    trace(
        finish,
        "let x = make(1); x.finish()",
        &["make 1", "use 1", "drop 1"],
        1,
    );
    trace(
        finish,
        "let x = make(1);
         let n = if true { x.finish() } else { 0 };
         mark(7);
         n",
        &["make 1", "use 1", "drop 1", "mark 7"],
        1,
    );
}

#[test]
fn a_write_ends_borrows_of_resources_even_through_branches_and_aliases() {
    let map = "let x = m.get(1);";
    let vec = "let x = v.get(0);";
    for (setup, borrow, write, cause) in [
        (MAP, map, "m.clear();", "m.clear"),
        (MAP, map, "m.remove(1);", "m.remove"),
        (MAP, map, "m.set(1, make(2));", "m.set"),
        (MAP, map, "m[1] = make(2);", "m[...] = ..."),
        (MAP, map, "m = Map.new();", "m = ..."),
        (VEC, vec, "v.set(0, make(2));", "v.set"),
        (VEC, vec, "v[0] = make(2);", "v[...] = ..."),
        (VEC, vec, "v = Vec.new();", "v = ..."),
        (MAP, map, "wipe(mut m);", "wipe"),
        (MAP, map, "if m.len() == 1 { m.clear(); }", "m.clear"),
        (
            MAP,
            "let other = m; let x = other.get(1);",
            "m.clear();",
            "m.clear",
        ),
    ] {
        let source = format!(
            "{RESOURCE}
            fn wipe(mut m: Map<u64, R>) uses {{ Console }} {{ m.clear(); }}
            fn main() -> u64 uses {{ Console }} {{ {setup} {borrow} {write} read(x) }}"
        );
        let out = refused(&source, "DROP_EXPIRED_BORROW");
        assert!(
            out.contains("'x'") && out.contains(cause) && out.contains("hint:"),
            "{source}\n{out}"
        );
    }
}

#[test]
fn a_later_argument_cannot_invalidate_an_earlier_borrow() {
    let source = format!(
        "{RESOURCE}
        fn wipe(mut m: Map<u64, R>) -> u64 uses {{ Console }} {{ m.clear(); 0 }}
        fn both(x: R, n: u64) -> u64 uses {{ Console }} {{ read(x) + n }}
        fn main() -> u64 uses {{ Console }} {{ {MAP} both(m.get(1), wipe(mut m)) }}"
    );
    let out = refused(&source, "DROP_EXPIRED_BORROW");
    assert!(out.contains("wipe(mut m)"), "{out}");
}

fn expired_closure(tail: &str) {
    let source = format!(
        "{RESOURCE}
        fn main() -> u64 uses {{ Console }} {{
            {MAP}
            let r = m.get(1);
            let f = || read(r);
            {tail}
        }}"
    );
    let out = refused(&source, "DROP_EXPIRED_BORROW");
    assert!(out.contains("m.remove"), "{out}");
}

#[test]
fn a_closure_cannot_read_a_removed_element() {
    expired_closure("m.remove(1); f()");
}

#[test]
fn a_nested_closure_cannot_read_a_removed_element() {
    expired_closure("let g = || f() + 1; m.remove(1); g()");
}

#[test]
fn a_closure_can_keep_a_number_copied_before_removal() {
    trace(
        "",
        &format!("{MAP} let n = read(m.get(1)); let f = || n; m.remove(1); f()"),
        &["make 1", "use 1", "drop 1"],
        1,
    );
}

#[test]
fn a_closure_capturing_the_map_reads_the_replacement() {
    trace(
        "",
        &format!("{MAP} let f = || read(m.get(1)); m.set(1, make(2)); f()"),
        &["make 1", "make 2", "drop 1", "use 2", "drop 2"],
        2,
    );
}

#[test]
fn continue_cannot_carry_a_dropped_element_into_the_next_iteration() {
    let source = format!(
        "{RESOURCE}
        fn main() -> u64 uses {{ Console }} {{
            let mut v = [make(1), make(2)];
            for x in v {{
                if read(x) == 1 {{ v.set(1, make(3)); continue; }}
            }}
            0
        }}"
    );
    let out = refused(&source, "DROP_EXPIRED_BORROW");
    assert!(out.contains("'x'") && out.contains("v.set"), "{out}");
}

#[test]
fn a_copied_number_and_a_shared_vector_survive_clear() {
    trace(
        "",
        &format!(
            "{MAP}
            let n = read(m.get(1));
            m.clear();
            let mut rows = Map<u64, Vec<u64>>.new();
            rows.set(1, [7, 8]);
            let row = rows.get(1);
            rows.clear();
            mark(n);
            n + row.get(1)"
        ),
        &["make 1", "use 1", "drop 1", "mark 1"],
        9,
    );
}
