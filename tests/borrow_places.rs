//! A borrowed element ends when the place it was read from can change, and only then.
use crate::engines;
use crate::support;
use engines::{ALL, refused};
use support::cli;

const ITEMS: &str = r#"module places
struct R { id: u64 }
impl Drop for R { fn drop(self) uses { Console } { Console.print("drop", self.id); } }
struct S { a: Map<u64, R>, b: Map<u64, u64>, c: Map<u64, R> }
struct Deep { s: S, n: u64 }
struct H { rows: Vec<R>, n: u64 }
struct Bag { items: Vec<R>, seen: Map<u64, u64> }
effect Ask { fn get(k: u64) -> u64; fn put(k: u64) -> u64; }
fn make(n: u64) -> R { new R { id: n } }
fn read(r: R) -> u64 uses { Console } { Console.print("use", r.id); r.id }
fn both(r: R, n: u64) -> u64 uses { Console } { read(r) + n }
fn late(r: R) -> u64 uses { Ask, Console } { let n = Ask.get(1); n + read(r) }
fn wipe(mut m: Map<u64, R>) -> u64 uses { Console } { m.clear(); 0 }
fn put_row(mut m: Map<u64, Vec<R>>) uses { Console } { m.get(1).set(0, make(9)); }
fn maps() -> S uses { Console } {
    let mut a = Map<u64, R>.new();
    a.set(1, make(1));
    let b = Map<u64, u64>.new();
    let mut c = Map<u64, R>.new();
    c.set(1, make(3));
    new S { a: a, b: b, c: c }
}
"#;

const MAP: &str = "let mut m = Map<u64, R>.new(); m.set(1, make(1));";
const ROWS: &str = "let mut m = Map<u64, Vec<R>>.new(); m.set(1, [make(1)]);";
const MAPS: &str = "let mut s = maps();";

fn program(setup: &str, body: &str) -> String {
    format!("{ITEMS}fn main() -> u64 uses {{ Console, Task }} {{ {setup} {body} }}")
}

/// Every engine reads and drops the resources in the order of `events`.
fn keeps(setup: &str, body: &str, events: &[&str], result: u64) {
    let source = program(setup, body);
    for args in ALL {
        let (out, _) = cli(&source, args, 0);
        let found: Vec<_> = out
            .lines()
            .filter(|line| matches!(line.split_once(' '), Some(("use" | "drop", _))))
            .collect();
        assert_eq!(found, events, "{args:?}: {source}\n{out}");
        assert!(
            out.trim_end().ends_with(&format!(" {result}")),
            "{args:?}: {source}\n{out}"
        );
    }
}

/// The read of `var` is refused because of `cause`, and only as an ended borrow.
fn ends(setup: &str, body: &str, var: &str, cause: &str) {
    let source = program(setup, body);
    let out = refused(&source, "DROP_EXPIRED_BORROW");
    let errors: Vec<_> = out.lines().filter(|line| line.contains("✗ [")).collect();
    let why = format!("cannot use '{var}' because `");
    assert!(
        errors
            .iter()
            .all(|e| e.contains("[DROP_EXPIRED_BORROW]") && e.contains(&why) && e.contains(cause)),
        "{source}\n{out}"
    );
    let advice = format!("hint: read the data you need from '{var}' before the change");
    assert!(out.contains(&advice), "{source}\n{out}");
}

#[test]
fn a_change_of_another_field_keeps_the_borrow() {
    for (change, events) in [
        ("s.b.set(1, 5);", &["use 1", "drop 1", "drop 3"][..]),
        ("s.c.remove(1);", &["drop 3", "use 1", "drop 1"]),
        ("wipe(mut s.c);", &["drop 3", "use 1", "drop 1"]),
    ] {
        keeps(
            MAPS,
            &format!("let x = s.a.get(1); {change} read(x)"),
            events,
            1,
        );
    }
    keeps(
        MAPS,
        "both(s.a.get(1), wipe(mut s.c))",
        &["drop 3", "use 1", "drop 1"],
        1,
    );
}

#[test]
fn a_change_of_another_nested_field_keeps_the_borrow() {
    keeps(
        MAPS,
        "let mut d = new Deep { s: s, n: 1 };
        let x = d.s.a.get(1);
        d.s.c.remove(1);
        d.n = 7;
        read(x)",
        &["drop 3", "use 1", "drop 1"],
        1,
    );
}

#[test]
fn a_change_of_the_same_field_ends_the_borrow() {
    let read_a = "let x = s.a.get(1);";
    ends(
        MAPS,
        &format!("{read_a} s.a.remove(1); read(x)"),
        "x",
        "s.a.remove",
    );
    ends(
        MAPS,
        &format!("{read_a} wipe(mut s.a); read(x)"),
        "x",
        "wipe",
    );
    ends(
        MAPS,
        "let mut d = new Deep { s: s, n: 1 }; let x = d.s.a.get(1); d.s.a.clear(); read(x)",
        "x",
        "d.s.a.clear",
    );
}

#[test]
fn a_named_row_keeps_its_elements_when_the_map_drops_it() {
    for row in [
        "let row = m.get(1);",
        "let row: Vec<R> = m.get(1);",
        "let mut row = Vec<R>.new(); row = m.get(1);",
        "let c = m.len() == 1; let row = if c { m.get(1) } else { m.get(1) };",
    ] {
        keeps(
            ROWS,
            &format!("{row} let r = row.get(0); m.remove(1); read(r)"),
            &["use 1", "drop 1"],
            1,
        );
    }
    keeps(
        MAP,
        "let other = take m; let r = other.get(1); m = Map.new(); read(r)",
        &["use 1", "drop 1"],
        1,
    );
    let report = refused(
        &program(
            MAP,
            "let other = m; let r = other.get(1); m = Map.new(); read(r)",
        ),
        "CONTAINER_ALIAS",
    );
    assert!(
        report.contains("hint: move it with `other = take m`"),
        "{report}"
    );
}

#[test]
fn a_row_ends_the_borrow_when_the_row_itself_changes() {
    let named = "let mut row = m.get(1); let r = row.get(0);";
    for (body, cause) in [
        ("let r = m.get(1).get(0); m.remove(1);", "m.remove"),
        (&format!("{named} row.set(0, make(5));") as &str, "row.set"),
        (&format!("{named} m.get(1).set(0, make(5));"), "set"),
        (&format!("{named} put_row(mut m);"), "put_row"),
        (
            &format!("{named} m.remove(1); row = Vec.new();"),
            "row = ...",
        ),
        (
            "let r = if true { let row = m.get(1); row.get(0) } else { m.get(1).get(0) };
            m.remove(1);",
            "m.remove",
        ),
    ] {
        ends(ROWS, &format!("{body} read(r)"), "r", cause);
    }
}

#[test]
fn an_element_inside_a_struct_of_the_map_ends_with_it() {
    let setup = "let mut m = Map<u64, H>.new(); let rows = [make(1)];
        m.set(1, new H { rows: rows, n: 1 });";
    ends(
        setup,
        "let h = m.get(1); let r = h.rows.get(0); m.get(1).rows.set(0, make(5)); read(r)",
        "r",
        "set",
    );
}

#[test]
fn a_closure_changes_a_container_when_it_runs() {
    let borrow = "let r = m.get(1);";
    for (change, cause) in [
        ("let g = || m.remove(1); g();", "m.remove"),
        ("let g = || wipe(mut m); g();", "wipe(mut m)"),
        ("let g = || m.remove(1); let h = || g(); h();", "m.remove"),
        (
            "let c = m.len() == 1; let g = if c { || m.remove(1) } else { || false }; g();",
            "m.remove",
        ),
    ] {
        ends(MAP, &format!("{borrow} {change} read(r)"), "r", cause);
    }
    ends(
        MAPS,
        "let r = s.a.get(1); let g = || s.a.remove(1); g(); read(r)",
        "r",
        "s.a.remove",
    );
    keeps(
        MAP,
        &format!("{borrow} let g = || m.remove(1); read(r)"),
        &["use 1", "drop 1"],
        1,
    );
    keeps(
        MAPS,
        "let r = s.a.get(1); let g = || s.c.remove(1); g(); read(r)",
        &["drop 3", "use 1", "drop 1"],
        1,
    );
}

#[test]
fn a_closure_still_changes_the_container_that_its_variable_had() {
    // An element can have a name of its own next to its place in the map.
    ends(
        ROWS,
        "let mut row = m.get(1); let g = || row.set(0, make(5));
        row = Vec.new();
        let r = m.get(1).get(0);
        g();
        read(r)",
        "r",
        "row.set",
    );
    ends(
        ROWS,
        "let c = m.len() == 1;
        let g = if c { let mut own = m.get(1); || own.set(0, make(5)) }
            else { let mut own = m.get(1); || own.set(0, make(6)) };
        let r = m.get(1).get(0);
        g();
        read(r)",
        "r",
        "own.set",
    );
    let second_name = "let c = m.len() == 1;
        let g = if c { let mut own = m; || own.remove(1) } else { || false };
        g(); m.len()";
    let report = refused(&program(MAP, second_name), "CONTAINER_ALIAS");
    assert!(
        report.contains("hint: use 'm' itself, because its elements cannot be copied"),
        "{report}"
    );
}

#[test]
fn a_closure_cannot_take_a_resource_out_of_the_block_that_drops_it() {
    for body in [
        "let g = if true { let mut own = take m; || own.remove(1) } else { || false }; g(); 0",
        "let g = if true { let own = make(7); || own.id } else { || 0 }; g()",
        "let g = if true { let own = [make(7)]; || own.len() } else { || 0 }; g()",
        "let g = if true { let own = make(7); let h = || own.id; h } else { || 0 }; g()",
        "let g = if true { let own = make(7); let h = || own.id; || h() + 1 } else { || 0 }; g()",
        "let g = if true { let own = make(7); if m.len() == 1 { || own.id } else { || 1 } }
            else { || 0 }; g()",
        "let g = if true {
            let own = make(7); let h = if m.len() == 1 { || own.id } else { || 1 }; h
        } else { || 0 }; g()",
        "let v = if true { let own = make(7); [|| own.id] } else { [|| 0] };
         let g = v.get(0); g()",
        "let v = if true { let own = make(7); let w = [|| own.id]; w } else { [|| 0] };
         let g = v.get(0); g()",
    ] {
        let report = refused(&program(MAP, body), "MVS_BORROW_ESCAPE_RETURN");
        assert!(
            report.contains(
                "cannot give a closure that can use 'own' from this block, where 'own' ends"
            ) && report.contains("hint: declare it before the block"),
            "{body}\n{report}"
        );
    }
    for body in [
        "let g = match make(7) { let own => || read(own) }; g()",
        "let g = match Some(make(7)) { Some(own) => || read(own), None => || 0 }; g()",
    ] {
        let report = refused(&program(MAP, body), "MVS_BORROW_ESCAPE_RETURN");
        assert!(
            report.contains(
                "cannot give a closure that can use 'own' from this match arm, where 'own' ends"
            ) && report.contains("hint: give the matched value a name before the `match`"),
            "{body}\n{report}"
        );
    }
    // The closure uses what does not end with the block. Native code has no such closure.
    for (body, events, result) in [
        (
            "let g = if true { || m.remove(1) } else { || false }; if g() { 1 } else { 0 }",
            &["drop 1"][..],
            "1",
        ),
        (
            "let g = if true { let row = m.get(1); || row.id } else { || 0 }; g()",
            &["drop 1"],
            "1",
        ),
        (
            "let g = if true { let own = make(7); let n = own.id; || n } else { || 0 }; g()",
            &["drop 7", "drop 1"],
            "7",
        ),
        (
            "let r = make(7); let g = match r { let own => || own.id }; g()",
            &["drop 7", "drop 1"],
            "7",
        ),
        (
            "let g = if true { let own = [5, 6]; || own[1] } else { || 0 }; g()",
            &["drop 1"],
            "6",
        ),
    ] {
        let (out, _) = cli(&program(MAP, body), &["run"], 0);
        let drops: Vec<_> = (out.lines())
            .filter(|line| line.starts_with("drop "))
            .collect();
        assert_eq!(drops, events, "{body}\n{out}");
        assert!(
            out.trim_end().ends_with(&format!("=> {result}")),
            "{body}\n{out}"
        );
    }
}

#[test]
fn a_closure_that_ends_its_own_borrow_runs_once() {
    let g = "let r = m.get(1);
        let g = || if true { let n = read(r); m.remove(1); n } else { 0 };";
    keeps(MAP, &format!("{g} g()"), &["use 1", "drop 1"], 1);
    ends(MAP, &format!("{g} g() + g()"), "g", "m.remove");
    ends(
        MAP,
        &format!("{g} let mut i = 0; while i < 2 {{ g(); i += 1; }} i"),
        "g",
        "m.remove",
    );
}

#[test]
fn a_closure_ends_a_borrow_in_the_same_expression() {
    ends(
        MAP,
        "let g = || m.remove(1); both(m.get(1), if g() { 1 } else { 0 })",
        "m.get(1)",
        "m.remove",
    );
    ends(
        "let mut v = [make(1), make(2)];",
        "let g = || v.set(1, make(3)); let mut t = 0; for r in v { g(); t += read(r); } t",
        "r",
        "v.set",
    );
}

#[test]
fn a_closure_that_reads_an_element_survives_a_change_of_another_capture() {
    keeps(
        MAP,
        "let mut b = Map<u64, u64>.new();
        b.set(1, 0);
        let r = m.get(1);
        let f = || read(r) + b.get(1);
        b.set(2, 5);
        f()",
        &["use 1", "drop 1"],
        1,
    );
    ends(
        MAP,
        "let r = m.get(1);
        let c = m.len() == 1;
        let f = if c { || read(r) } else { || 0 };
        m.remove(1);
        f()",
        "f",
        "m.remove",
    );
}

#[test]
fn a_handler_arm_changes_a_container_when_the_effect_runs() {
    let borrow = "let r = m.get(1);";
    let ask = "handle Ask.get(1) with Ask { get(k) => wipe(mut m), put(k) => 0 }";
    ends(
        MAP,
        &format!("{borrow} let x = {ask}; x + read(r)"),
        "r",
        "wipe",
    );
    ends(MAP, &format!("{borrow} both(r, {ask})"), "r", "wipe");
    ends(
        MAP,
        &format!(
            "{borrow} let mut i = 0; let mut t = 0;
            while i < 2 {{ t += read(r); t += {ask}; i += 1; }} t"
        ),
        "r",
        "wipe",
    );
    keeps(
        MAPS,
        "let r = s.a.get(1);
        let x = handle Ask.get(1) with Ask { get(k) => wipe(mut s.c), put(k) => 0 };
        x + read(r)",
        &["drop 3", "use 1", "drop 1"],
        1,
    );
}

#[test]
fn a_handler_arm_cannot_read_what_an_arm_ended() {
    for (body, arms) in [
        (
            "Ask.put(1) + Ask.get(1)",
            "get(k) => read(r), put(k) => wipe(mut m)",
        ),
        (
            "Ask.get(1) + Ask.get(2)",
            "get(k) => if true { let n = read(r); m.clear(); n } else { 0 }, put(k) => 0",
        ),
    ] {
        ends(
            MAP,
            &format!("let r = m.get(1); handle {body} with Ask {{ {arms} }}"),
            "r",
            "m",
        );
    }
    ends(
        MAP,
        "let r = m.get(1); let f = || read(r);
        handle Ask.put(1) + Ask.get(1) with Ask { get(k) => f(), put(k) => wipe(mut m) }",
        "f",
        "wipe(mut m)",
    );
}

#[test]
fn handled_code_cannot_read_an_element_after_an_arm_dropped_it() {
    // The closure has the row that the map still has, so the arm changes no name that the handled
    // code uses.
    let setup = &format!(
        "{ROWS} let mut row = m.get(1); let g = || row.set(0, make(5)); row = Vec.new();
        let r = m.get(1).get(0);"
    );
    let with = "with Ask { get(k) => if true { g(); 1 } else { 0 }, put(k) => 0 }";
    let handle = |body: &str| format!("handle {body} {with}");
    ends(setup, &handle("Ask.get(1) + read(r)"), "r", "row.set");
    ends(setup, &handle("late(r)"), "r", "row.set");
    let element = &handle("late(m.get(1).get(0))");
    ends(setup, element, "m.get(1).get(0)", "row.set");
    let closure = format!("let f = || Ask.get(1) + read(r); {}", handle("f()"));
    ends(setup, &closure, "f", "row.set");
    let turns = "if true { let mut i = 0; let mut t = 0;
        while i < 2 { t += read(r); t += Ask.get(1); i += 1; } t } else { 0 }";
    ends(setup, &handle(turns), "r", "row.set");
    keeps(
        setup,
        &handle("read(r) + Ask.get(1)"),
        &["use 1", "drop 1", "drop 5"],
        2,
    );
}

#[test]
fn a_while_condition_reads_the_state_after_the_body() {
    let start = "let r = m.get(1); let mut i = 0;";
    for (var, before, condition) in [
        ("f", "let f = || read(r);", "f() > 0 && i < 2"),
        ("r", "", "r.id > 0 && i < 2"),
        ("r", "", "i < 2 && read(r) > 0"),
    ] {
        ends(
            MAP,
            &format!("{start} {before} while {condition} {{ m.remove(1); i += 1; }} i"),
            var,
            "m.remove",
        );
    }
    ends(
        MAP,
        &format!("{start} while read(r) > 0 && wipe(mut m) == 0 && i < 2 {{ i += 1; }} i"),
        "r",
        "wipe",
    );
}

#[test]
fn a_while_condition_keeps_a_borrow_that_no_later_turn_reads() {
    keeps(
        MAP,
        "let r = m.get(1); let mut i = 0;
        while r.id > 0 { i += read(r); m.remove(1); break; } i",
        &["use 1", "drop 1"],
        1,
    );
    keeps(
        MAPS,
        "let r = s.a.get(1); let mut i = 0;
        while r.id > 0 && i < 2 { s.b.set(i, 1); i += 1; } i",
        &["drop 1", "drop 3"],
        2,
    );
}

#[test]
fn a_par_for_does_not_move_an_element_read_before_it() {
    let setup = "let mut v = [make(1), make(2)]; let d = v.get(0);";
    let turns = "par_for i in 0..2 { v.set(i, make(i + 5)); }";
    let source = program(setup, &format!("let n = read(d); {turns} n"));
    for args in ALL {
        let (out, _) = cli(&source, args, 0);
        assert!(out.contains("use 1"), "{args:?}: {out}");
        for id in [1, 2, 5, 6] {
            let line = format!("drop {id}");
            assert_eq!(
                out.lines().filter(|found| *found == line).count(),
                1,
                "{args:?}: {out}"
            );
        }
    }
    ends(setup, &format!("{turns} read(d)"), "d", "v.set");
}

#[test]
fn a_program_that_follows_the_advice_runs() {
    let read_first = "let r = m.get(1); let n = read(r); m.set(1, make(2)); n";
    keeps(MAP, read_first, &["use 1", "drop 1", "drop 2"], 1);
    let new_name = "let r = m.get(1); m.set(1, make(2)); let next = m.get(1); read(next)";
    keeps(MAP, new_name, &["drop 1", "use 2", "drop 2"], 2);

    let setup = "let mut v = [make(1)]; let mut t = 0;";
    let turn = "for r in v { t += read(r); v.set(0, make(2)); } t";
    let out = refused(&program(setup, turn), "DROP_EXPIRED_BORROW");
    let advice = "hint: leave the loop with `break` after the change, or loop over the indices";
    assert!(out.contains(advice), "{out}");
    let leaves = "for r in v { t += read(r); v.set(0, make(2)); break; } t";
    keeps(setup, leaves, &["use 1", "drop 1", "drop 2"], 1);
    let indices = "for i in 0..v.len() { t += read(v.get(i)); v.set(i, make(2)); } t";
    keeps(setup, indices, &["use 1", "drop 1", "drop 2"], 1);
}

#[test]
fn a_loop_over_one_field_can_change_another() {
    let setup = "let items = [make(5), make(6)]; let seen = Map<u64, u64>.new();
        let mut b = new Bag { items: items, seen: seen };";
    keeps(
        setup,
        "for r in b.items { b.seen.set(r.id, read(r)); } b.seen.len()",
        &["use 5", "use 6", "drop 5", "drop 6"],
        2,
    );
}

#[test]
fn a_contract_can_name_a_borrowed_element() {
    let source = format!(
        "{ITEMS}fn first(v: Vec<R>) -> u64
            requires {{ v.len() > 0 }}
            ensures |r| {{ if r > 0 {{ let x = v.get(0); x.id == r }} else {{ true }} }}
        {{ v.get(0).id }}
        fn main() -> u64 uses {{ Console }} {{ let v = [make(4)]; first(v) }}"
    );
    // The solver cannot translate a `let`, and only the interpreter runs such a contract.
    let (out, _) = cli(&source, &["run"], 0);
    assert!(
        out.contains("drop 4") && out.trim_end().ends_with(" 4"),
        "{out}"
    );
}

#[test]
fn a_contract_cannot_own_a_resource() {
    for value in [
        "make(r)",
        "if r > 1 { v.get(0) } else { make(r) }",
        "if r > 1 { make(r) } else { v.get(0) }",
    ] {
        refused(
            &format!(
                "{ITEMS}fn first(v: Vec<R>) -> u64
                    ensures |r| {{ if r > 0 {{ let x = {value}; x.id == r }} else {{ true }} }}
                {{ v.get(0).id }}
                fn main() -> u64 uses {{ Console }} {{ let v = [make(4)]; first(v) }}"
            ),
            "CONTRACT_EFFECT",
        );
    }
}
