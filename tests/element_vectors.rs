//! A vector of enums, containers, or structs that own a container gives the same values and faults
//! on every engine. The vector owns its elements, and what reads one only borrows it.
use crate::engines;
use crate::support;
use engines::{ALL, refused, runs};
use support::cli;

/// What a program can do with elements. `new(n)` makes one of the type `T`, and `k` gives the `n`
/// back. `reuse()` allocates, so an element that was freed has other words after it.
const FORMS: &[(&str, u64)] = &[
    ("let v = made(20); reuse(); all(v) + v.len()", 210),
    (
        "let mut v = Vec<T>.with_capacity(2); for i in 0..5 { v.push(new(i)); } reuse(); k(v[4]) * 10 + k(v.get(3))",
        43,
    ),
    (
        "let mut v = Vec<T>.new(); v.reserve(3); v.push(new(7)); k(v[0]) * 10 + v.len()",
        71,
    ),
    // A variable that goes into the vector is not freed with its scope.
    (
        "let mut v = Vec<T>.new(); for i in 0..9 { let x = new(i); v.push(x); } reuse(); all(v)",
        36,
    ),
    (
        "let mut v = made(3); for i in 0..9 { let x = new(i); if i > 6 { v.push(x); } } reuse(); all(v) * 10 + v.len()",
        185,
    ),
    (
        "let mut v = made(3); let x = new(8); v[0] = x; let y = new(5); v.set(2, y); v.set(1, new(6)); reuse(); k(v[0]) * 100 + k(v[1]) * 10 + k(v[2])",
        865,
    ),
    (
        "let mut v = made(1); add(mut v, 4); add(mut v, 9); reuse(); k(v[1]) * 10 + k(v[2])",
        49,
    ),
    (
        "let mut h = new Holder { v: made(2), n: 3 }; let x = new(6); h.v.push(x); h.v.push(new(1)); reuse(); all(h.v) * 10 + h.n",
        83,
    ),
    (
        "let mut v = made(1); let x = new(4); let y = new(2); give(mut v, take x); v.push(if v.len() > 1 { y } else { new(9) }); reuse(); k(v[1]) * 10 + k(v[2])",
        42,
    ),
    (
        "let mut v: Vec<T> = Vec.new(); v.push(new(4)); let mut h = new Holder { v: Vec.with_capacity(1), n: 1 }; h.v.push(new(3)); reuse(); all(v) * 10 + all(h.v)",
        43,
    ),
    // Reading does not take the element.
    (
        "let v = made(9); let mut s = 0; for x in v { s += k(x); } reuse(); for i in 0..v.len() { s += k(v[i]); } s + all(v)",
        108,
    ),
    // A loop gives the elements that were there at its start.
    (
        "let mut v = made(4); let mut s = 0; for x in v { if v.len() < 9 { v.push(new(7)); v[3] = new(1); } s = s * 10 + k(x); } reuse(); s * 100 + all(v)",
        12332,
    ),
    (
        "let mut v = made(4); let mut s = 0; for x in v { add(mut v, 2); s = s * 10 + k(x); } reuse(); s * 100 + all(v)",
        12314,
    ),
    (
        "let v = made(4); let f = |i| k(v[i]) + v.len(); let s = f(3) * 10 + f(1); reuse(); s * 10 + all(v)",
        756,
    ),
    (
        "let v = made(4); let w = v; reuse(); all(w) * 10 + k(v[2])",
        62,
    ),
    // Literals, arguments and results.
    (
        "let v: Vec<T> = [new(3), new(1), new(2)]; reuse(); k(v[0]) * 100 + k(v[1]) * 10 + k(v[2])",
        312,
    ),
    (
        "let a = new(4); let v: Vec<T> = [a, new(5)]; reuse(); k(v[0]) * 10 + all(v)",
        49,
    ),
    ("all([new(3), new(4)]) * 10 + all(made(3))", 73),
    (
        "let v: Vec<T> = []; let w = if v.len() == 0 { made(3) } else { v }; reuse(); all(w)",
        3,
    ),
    (
        "let mut g = Vec<Vec<T>>.new(); for i in 0..4 { let v = made(i); g.push(v); } reuse(); let mut s = 0; for v in g { s = s * 10 + all(v); } s * 10 + g[2].len()",
        132,
    ),
];

const ITEMS: &str = "
enum Three { One, Two { n: u64 }, Owner { row: Vec<u64> } }
struct Bag { on: bool, row: Vec<u64>, x: f64, name: str }
struct Pair { bag: Bag, three: Three }
struct Holder { v: Vec<T>, n: u64 }
fn row(n: u64) -> Vec<u64> { let mut v = Vec.new(); for i in 0..n { v.push(n); } v }
fn bag(n: u64) -> Bag { new Bag { on: n > 3, row: row(n), x: 0.5, name: \"ab\" } }
fn in_bag(b: Bag) -> u64 {
    if b.on == (b.row.len() > 3) && b.x < 1.0 && Str.len(b.name) == 2 { b.row.len() } else { 99 }
}
fn three(n: u64) -> Three {
    if n == 0 { Three.One } else if n % 2 == 1 { new Three.Two { n: n } } else { new Three.Owner { row: row(n) } }
}
fn in_three(t: Three) -> u64 { match t { Three.One => 0, Three.Two as x => x.n, Three.Owner as o => o.row.len() } }
fn new(n: u64) -> T { NEW }
fn k(x: T) -> u64 { K }
fn made(n: u64) -> Vec<T> { let mut v = Vec<T>.new(); for i in 0..n { v.push(new(i)); } v }
fn all(v: Vec<T>) -> u64 { let mut s = 0; for x in v { s += k(x); } s }
fn add(mut v: Vec<T>, n: u64) { let x = new(n); v.push(x); }
fn give(mut v: Vec<T>, take x: T) { v.push(x); }
fn reuse() -> u64 { let mut s = 0; for i in 0..40 { let r = row(i % 8); s += r.len(); } s }
";

/// A type of element, what makes one, and what gives its number back.
const ELEMENTS: &[[&str; 3]] = &[
    ["Three", "three(n)", "in_three(x)"],
    ["Bag", "bag(n)", "in_bag(x)"],
    [
        "Pair",
        "new Pair { bag: bag(n), three: three(n) }",
        "if in_bag(x.bag) == in_three(x.three) { in_three(x.three) } else { 99 }",
    ],
    ["Vec<u64>", "row(n)", "x.len()"],
    [
        "Vec<str>",
        "let mut v = Vec.new_str(); for i in 0..n { v.push(\"a\"); } v",
        "x.len()",
    ],
    [
        "Map<str,u64>",
        "let mut m = Map<str,u64>.new(); m.set(\"a\", n); m",
        "x.get(\"a\")",
    ],
    [
        "Option<u64>",
        "if n == 0 { Option<u64>.None } else { new Option<u64>.Some { value: n } }",
        "match x { Option<u64>.Some as s => s.value, Option<u64>.None => 0 }",
    ],
];

#[test]
fn every_form_works_with_every_type_of_element() {
    for [ty, new, k] in ELEMENTS {
        let mut source = ITEMS.replace("NEW", new).replace(" K ", &format!(" {k} "));
        let mut main = String::new();
        for (nth, (body, _)) in FORMS.iter().enumerate() {
            source += &format!("fn case_{nth}() -> u64 {{ {body} }}\n");
            main += &format!("Console.print(case_{nth}()); ");
        }
        source = source.replace("<T>", &format!("<{ty}>"));
        source = source.replace("-> T ", &format!("-> {ty} "));
        source = source.replace("x: T", &format!("x: {ty}"));
        let source =
            format!("module m\n{source}fn main() -> u64 uses {{ Console }} {{ {main} 0 }}");
        let expected: Vec<u64> = FORMS.iter().map(|(_, value)| *value).collect();
        for args in ALL {
            let (out, _) = cli(&source, args, 0);
            let values: Vec<u64> = out.lines().filter_map(|line| line.parse().ok()).collect();
            assert_eq!(values, expected, "{ty}: {args:?}");
        }
    }
}

#[test]
fn a_container_keeps_only_what_nothing_else_owns() {
    let owned_by_another = "a container owns its elements, so it cannot keep";
    let returned = "from this closure";
    let moved = "previously";
    // `x` is a parameter that is only borrowed, and `h.v` a vector that `h` owns.
    let cases = [
        ("g.push(x);", owned_by_another),
        (
            "g.push(if g.len() > 9 { x } else { new() });",
            owned_by_another,
        ),
        ("g.set(0, v[0]);", owned_by_another),
        ("g[0] = h.v.get(0);", owned_by_another),
        ("g.push(b.x);", owned_by_another),
        ("let y = h.v.get(0); g.push(y);", owned_by_another),
        ("for y in h.v { g.push(y); }", owned_by_another),
        ("let mut y = new(); y = b.x; g.push(y);", owned_by_another),
        (
            "let mut y = new(); if g.len() > 0 { y = b.x; } let z = y; g.push(z);",
            owned_by_another,
        ),
        (
            "let mut n = new Holder { v: [new()] }; n.v.push(x);",
            owned_by_another,
        ),
        ("let n: Vec<T> = [new(), x];", owned_by_another),
        (
            "let mut m = Map<u64,T>.new(); m.set(1, x);",
            owned_by_another,
        ),
        (
            "let mut m = Map<u64,T>.new(); m[1] = b.x;",
            owned_by_another,
        ),
        ("let f = |i| [x].len() + i; f(1);", owned_by_another),
        ("put(mut g, x);", owned_by_another),
        ("let same = |i| i; g.push(same(x));", returned),
        ("let same = |i| i; let y = same(x); g.push(y);", returned),
        (
            "g.push(handle x with Ask { ask(i) => i });",
            owned_by_another,
        ),
        (
            "let mut m = Map<u64,T>.new(); g.push(m.get_or(1, x));",
            owned_by_another,
        ),
        ("let y = new(); g.push(y); g.push(y);", moved),
        ("let y = new(); g[0] = y; read(y);", moved),
        ("let y = new(); let n: Vec<T> = [y, y];", moved),
        (
            "let y = new(); if g.len() > 0 { g.push(y); } read(y);",
            moved,
        ),
        (
            "let y = new(); for i in 0..2 { g.push(y); }",
            "would be moved again",
        ),
    ];
    for (ty, new) in [
        ("Vec<u64>", "[1]"),
        ("Bag", "new Bag { on: true, row: [1] }"),
        ("Three", "new Three.Owner { row: [1] }"),
        ("Res", "new Res { id: 1 }"),
    ] {
        for (body, reason) in cases {
            // No variable of the other types gets a second value.
            if body.contains("y = b.x") && !ty.starts_with("Vec") {
                continue;
            }
            let source = format!(
                "table Log {{ n: u64 }}
struct Bag {{ on: bool, row: Vec<u64> }}
enum Three {{ One, Owner {{ row: Vec<u64> }} }}
struct Res {{ id: u64 }}
impl Drop for Res {{ fn drop(self) uses {{ Log }} {{ Log.insert(self.id); }} }}
effect Ask {{ fn ask(i: u64) -> u64; }}
struct Holder {{ v: Vec<{ty}> }}
struct Box {{ x: {ty} }}
fn new() -> {ty} {{ {new} }}
fn read(x: {ty}) -> u64 {{ 1 }}
fn put<T>(mut g: Vec<T>, x: T) {{ g.push(x); }}
fn f(mut g: Vec<{ty}>, x: {ty}, v: Vec<{ty}>, h: Holder, b: Box) uses {{ Log }} {{ {} }}
fn main() -> u64 {{ 1 }}",
                body.replace("<T>", &format!("<{ty}>"))
                    .replace(",T>", &format!(",{ty}>"))
            );
            let (out, err) = cli(&source, &["check"], 2);
            assert!((out + &err).contains(reason), "{ty}: {body}\n{err}");
        }
    }
}

const BAGS: &str = "module bags
struct Bag { tag: u64, row: Vec<u64>, tail: u64 }
fn bag(x: u64) -> Bag { new Bag { row: [x, x + 1], tail: x + 2, tag: x } }
fn digits(b: Bag) -> u64 { b.tag * 100 + b.row.get(1) * 10 + b.tail }
";

#[test]
fn vector_row_ownership_after_replacement() {
    let source = BAGS.to_owned()
        + "fn turns(n: u64) -> u64 {
    let mut s = 0;
    for i in 0..n {
        let mut v = Vec<Bag>.with_capacity(1);
        v.push(bag(i));
        v.push(bag(2));
        v.push(bag(i + 1));
        v.set(0, bag(4));
        v[2] = bag(6);
        s += digits(v[0]) * 1000000 + digits(v.get(1)) * 1000 + digits(v[2]);
    }
    s
}
fn main() -> u64 uses { Mem } {
    let before = Mem.live_allocs();
    let value = turns(20);
    value * 1000 + Mem.live_allocs() - before
}";
    // Each turn reads 456, 234 and 678 and releases all five rows.
    runs(&source, ALL, "9124693560000");
}

#[test]
fn vector_row_ownership_through_aliases() {
    let source = BAGS.to_owned()
        + "struct Outer { inner: Bag }
fn outer(x: u64) -> Outer { new Outer { inner: bag(x) } }
fn snapshot_and_alias() -> u64 {
    let mut v = [outer(1), outer(2)];
    let w = v;
    let mut s = 0;
    for b in v {
        if s == 0 { v[1] = outer(4); }
        s = s * 10 + b.inner.row.get(1);
    }
    v.set(0, outer(6));
    s * 100 + w[0].inner.row.get(1) * 10 + w[1].inner.row.get(1)
}
fn main() -> u64 uses { Mem } {
    let before = Mem.live_allocs();
    let value = snapshot_and_alias();
    value * 100 + Mem.live_allocs() - before
}";
    // The loop sees the original rows (2, 3), while w sees both replacements (7, 5).
    runs(&source, ALL, "237500");
}

#[test]
fn vector_row_ownership_when_a_later_argument_replaces_an_aliased_element() {
    let source = BAGS.to_owned()
        + "fn replace(mut v: Vec<Bag>) -> u64 { v.set(0, bag(4)); 2 }
fn read(b: Bag, t: u64) -> u64 { b.row.get(1) * 10 + t }
fn run() -> u64 {
    let mut v = [bag(1)];
    let w = v;
    read(w[0], replace(mut v))
}
fn main() -> u64 uses { Mem } {
    let before = Mem.live_allocs();
    let value = run();
    value * 1000 + Mem.live_allocs() - before
}";
    runs(&source, ALL, "22000");
}

const ROWS: &str = "
effect Ask { fn ask(x: Vec<u64>) -> Vec<u64>; }
struct Bag { row: Vec<u64> }
fn row(n: u64) -> Vec<u64> { let mut v = Vec.new(); for i in 0..n { v.push(n); } v }
fn eat(take x: Vec<u64>) -> u64 { x.len() }
fn call(f: fn(Vec<u64>) -> Vec<u64>, x: Vec<u64>) -> Vec<u64> { f(x) }
fn all(g: Vec<Vec<u64>>) -> u64 { let mut s = 0; for x in g { s = s * 10 + x.len(); } s }
fn reuse() -> u64 { let mut s = 0; for i in 0..40 { let r = row(i % 8); s += r.len(); } s }
";

/// `y` gets a borrowed value and keeps it on one path.
#[test]
fn a_borrowed_value_stays_borrowed_under_another_name() {
    for body in [
        "let mut y = row(1); y = x; y",
        "let mut y = row(1); y = x; return y;",
        "let mut y = row(1); if x.len() > 1 { y = x; } y",
        "let mut y = row(1); y = x; eat(take y); row(1)",
        "let mut y = row(1); y = x; let b = new Bag { row: y }; row(1)",
        "if x.len() > 1 { let mut y = row(1); y = x; y } else { row(1) }",
        "match x.len() { 1 => row(1), let n => if n > 2 { let mut y = row(1); y = x; y } else { row(1) } }",
        "let mut y = row(1); for i in 0..3 { eat(take y); y = x; } row(1)",
        "let mut y = row(1); let mut z = row(2); for i in 0..3 { eat(take y); y = z; z = x; } row(1)",
        "let mut y = row(1); while eat(take y) < 3 { y = x; } row(1)",
        "handle x with Ask { ask(i) => i }",
        "handle row(1) with Ask { ask(i) => i }",
        "let same = |i| i; call(same, x)",
    ] {
        let source =
            format!("{ROWS}fn f(x: Vec<u64>) -> Vec<u64> {{ {body} }}\nfn main() -> u64 {{ 1 }}");
        let (out, err) = cli(&source, &["check"], 2);
        assert!((out + &err).contains("borrow"), "{body}\n{err}");
    }
}

#[test]
fn a_variable_gets_a_new_value_after_a_container_kept_the_old_one() {
    for (body, value) in [
        (
            "let mut y = row(2); g.push(y); y = row(3); g.push(y); y = row(4); reuse(); all(g) * 10 + y.len()",
            "234",
        ),
        (
            "let mut y = row(0); for i in 0..5 { y.push(i); if y.len() == 2 { g.push(y); y = row(1); } } g.push(y); reuse(); all(g)",
            "22221",
        ),
        (
            "let mut y = row(2); y = g0[0]; let n = y.len(); y = row(n); g.push(y); reuse(); all(g) * 10 + all(g0)",
            "55",
        ),
        (
            "let mut y = row(1); if g0.len() > 0 { g.push(y); y = row(2); } else { y = row(3); } reuse(); all(g) * 10 + y.len()",
            "12",
        ),
    ] {
        let source = format!(
            "{ROWS}fn main() -> u64 {{ let mut g = Vec<Vec<u64>>.new(); let g0: Vec<Vec<u64>> = [row(5)]; {body} }}"
        );
        runs(&source, ALL, value);
    }
}

#[test]
fn the_error_says_how_a_container_can_keep_the_value() {
    let source = "fn add(mut g: Vec<Vec<u64>>, x: Vec<u64>) { g.push(x); }\nfn main() -> u64 { 1 }";
    let (out, _) = cli(source, &["check"], 2);
    for advice in [
        "change parameter 'x' to `take x: Vec<u64>`",
        "keep a copy: `x.slice(0, x.len())`",
    ] {
        assert!(out.contains(advice), "{out}");
    }

    let source = "fn give(x: Vec<Vec<u64>>) -> Vec<Vec<u64>> { x }\nfn main() -> u64 { 1 }";
    let (out, _) = cli(source, &["check"], 2);
    let replacement = "take x: Vec<Vec<u64>>";
    assert!(out.contains(&format!("to `{replacement}`")), "{out}");
    let fixed = source.replacen("x: Vec<Vec<u64>>", replacement, 1);
    cli(&fixed, &["check"], 0);
}

#[test]
fn an_enum_without_fields_is_an_element() {
    let source = "
enum Color { Red, Green, Blue }
fn k(c: Color) -> u64 { match c { Color.Red => 1, Color.Green => 2, Color.Blue => 3 } }
fn main() -> u64 {
    let mut v = [Color.Red, Color.Blue];
    for i in 0..20 { v.push(if i % 2 == 0 { Color.Green } else { Color.Blue }); }
    v[1] = Color.Red;
    let mut s = 0;
    for c in v { s = (s * 5 + k(c)) % 1000003; }
    s * 100 + v.len()
}";
    let (out, _) = cli(source, &["run"], 0);
    let value = out.trim_end().rsplit(' ').next().unwrap();
    assert!(value.ends_with("22"), "{out}");
    runs(source, ALL, value);
}

const RESOURCE: &str = "module m
table Log { n: u64 }
struct Res { id: u64 }
impl Drop for Res { fn drop(self) uses { Log } { Log.insert(self.id); } }";

// 8 and 9 mark points in the program. Only a destructor can write 1 or 2.
fn resource_drops(items: &str, body: &str, order: &str) {
    let source = format!(
        "{RESOURCE}
fn res(n: u64) -> Res {{ new Res {{ id: n }} }}
{items}
fn turn() uses {{ Log }} {{ {body} }}
fn main() -> u64 uses {{ Log }} {{
    turn();
    let mut order = 0;
    for i in 0..Log.len() {{ order = order * 10 + Log[i].n; }}
    order
}}"
    );
    runs(&source, ALL, order);
}

#[test]
fn a_pushed_resource_lives_until_vector_exit() {
    resource_drops(
        "",
        "let mut v = Vec<Res>.new(); v.push(res(1)); Log.insert(9);",
        "91",
    );
}

#[test]
fn set_drops_the_old_resource_before_vector_exit() {
    resource_drops(
        "",
        "let mut v = Vec<Res>.new();
        v.push(res(1));
        Log.insert(8);
        v.set(0, res(2));
        Log.insert(9);",
        "8192",
    );
}

#[test]
fn index_assignment_drops_only_the_replaced_resource() {
    resource_drops(
        "",
        "let mut v = [res(1), res(2)];
        Log.insert(8);
        v[1] = res(3);
        Log.insert(9);",
        "82913",
    );
}

#[test]
fn json_tail_getter_runs_before_vector_cleanup() {
    let source = r#"module saved
fn saved() -> str {
    let mut v = Vec<JsonDoc>.new();
    v.push(Json.parse("{\"a\":\"hello\"}"));
    let d = v.get(0);
    sanitize(d.get_str("a"))
}
fn main() -> u64 { Str.len(saved()) }
"#;
    runs(source, ALL, "5");
}

#[test]
fn replacing_a_document_invalidates_its_borrow() {
    let source = r#"module stale_doc
fn main() -> u64 {
    let mut docs = Vec<JsonDoc>.new();
    docs.push(Json.parse("{\"a\":1}"));
    let borrowed = docs.get(0);
    docs.set(0, Json.parse("{\"b\":2}"));
    borrowed.len()
}
"#;
    let out = refused(source, "DROP_EXPIRED_BORROW");
    assert!(
        out.contains("'borrowed'") && out.contains("docs.set"),
        "{out}"
    );
}

#[test]
fn json_getter_outlives_replacement_and_vector_exit() {
    let source = r#"module json_vec
fn made() -> Vec<JsonDoc> {
    let mut docs = Vec<JsonDoc>.with_capacity(1);
    let first = Json.parse("{\"user\":\"alice\"}");
    docs.push(first);
    docs.push(Json.parse("{\"x\":1,\"y\":2}"));
    docs
}
fn read() -> str {
    let mut docs = made();
    let d = docs.get(0);
    let name = sanitize(d.get_str("user"));
    docs.set(0, Json.parse("{\"a\":1,\"b\":2,\"c\":3}"));
    if docs[0].len() != 3 || docs[1].len() != 2 { return "bad"; }
    name
}
fn main() -> u64 uses { Mem } {
    let live = Mem.live_allocs();
    let freed = Mem.freed_allocs();
    let name = read();
    if Mem.live_allocs() != live { return 1; }
    if !Str.eq(name, "alice") { return 2; }
    Mem.freed_allocs() - freed
}
"#;
    // The vector and all three documents have been freed.
    runs(source, ALL, "4");
}

#[test]
fn only_the_caller_drops_the_resource_in_a_returned_vector() {
    let made = "fn made() -> Vec<Res> uses { Log } {
        let r = new Res { id: 1 };
        let mut v = Vec<Res>.new();
        v.push(r);
        v
    }";
    resource_drops(made, "let v = made(); Log.insert(8 + v[0].id);", "91");
}

#[test]
fn a_vector_literal_owns_its_resource() {
    resource_drops(
        "",
        "let v = [new Res { id: 1 }]; Log.insert(8 + v.len());",
        "91",
    );
}

#[test]
fn a_vector_cannot_own_a_borrowed_resource_even_inside_a_holder() {
    for (param, element, value) in [
        ("r: Res", "Res", "r"),
        ("h: Holder", "Holder", "h"),
        ("r: Res", "Holder", "new Holder { r: r }"),
    ] {
        let borrowed = format!(
            "{RESOURCE}
struct Holder {{ r: Res }}
fn add({param}) uses {{ Log }} {{ let mut v = Vec<{element}>.new(); v.push({value}); }}
fn main() -> u64 {{ 1 }}"
        );
        refused(&borrowed, "MVS_MOVE_FROM_BORROW");
    }
}

#[test]
fn replacing_a_holder_drops_its_resource_before_vector_exit() {
    resource_drops(
        "struct Holder { r: Res }",
        "let mut v = Vec<Holder>.new();
        let r = res(1);
        let h = new Holder { r: r };
        v.push(h);
        Log.insert(8);
        v.set(0, new Holder { r: res(2) });
        Log.insert(9);",
        "8192",
    );
}

const HOLDER: &str = "struct Holder { r: Res }
fn make(n: u64) -> Holder { new Holder { r: new Res { id: n } } }";

#[test]
fn iteration_cannot_read_a_holder_after_its_resource_was_replaced() {
    let source = format!(
        "{RESOURCE}
        {HOLDER}
        fn main() -> u64 uses {{ Log }} {{
            let mut v = [make(1), make(2)];
            for x in v {{
                if x.r.id == 1 {{ v.set(1, make(3)); }}
            }}
            Log.len()
        }}"
    );
    let out = refused(&source, "DROP_EXPIRED_BORROW");
    assert!(out.contains("'x'") && out.contains("v.set"), "{out}");
}

#[test]
fn breaking_after_replacement_drops_each_holder_resource_once() {
    resource_drops(
        HOLDER,
        "let mut v = [make(1), make(2)];
        for x in v {
            if x.r.id == 1 { v.set(1, make(3)); break; }
        }
        Log.insert(9);",
        "2913",
    );
}

#[test]
fn iteration_reads_the_original_rows_across_replacement_and_releases_them() {
    let source = "module snapshot
struct Row { a: Vec<u64> }
fn work() -> u64 {
    let mut v = [new Row { a: [1] }, new Row { a: [2] }];
    let mut sum = 0;
    for x in v {
        v[1] = new Row { a: [3] };
        sum += x.a.get(0);
    }
    sum + v[1].a.get(0)
}
fn main() -> u64 uses { Mem } {
    let live = Mem.live_allocs();
    let n = work();
    n + (Mem.live_allocs() - live) * 100
}";
    runs(source, ALL, "6");
}

// Return the containers from a helper so a local arena cannot hide missing drops.
fn runs_without_element_leaks(items: &str, expected: &str) {
    let source = format!(
        "module ownership
{items}
fn main() -> u64 uses {{ Mem }} {{
    let before = Mem.live_allocs();
    let result = work();
    if Mem.live_allocs() == before {{ result }} else {{ 0 }}
}}"
    );
    runs(&source, ALL, expected);
}

#[test]
fn retained_rows_survive_replacement_and_all_rows_are_released() {
    let items = "fn row(n: u64) -> Vec<T> {
    let mut v = Vec<T>.new();
    for i in 0..n { v.push(X); }
    v
}
fn rows() -> Vec<Vec<T>> { [row(1), row(2)] }
fn work() -> u64 {
    let mut v = rows();
    let first = v[0];
    let second = v.get(1);
    v[0] = row(3);
    v.set(1, row(5));
    v.set(1, row(4));
    first.len() * 1000 + second.len() * 100 + v[0].len() * 10 + v[1].len()
}";
    for (ty, value) in [("bool", "true"), ("f64", "1.5"), ("str", "\"a\"")] {
        runs_without_element_leaks(&items.replace('T', ty).replace('X', value), "1234");
    }
}

#[test]
fn iteration_keeps_the_original_optional_rows_until_the_loop_ends() {
    let items = "fn rows() -> Vec<Option<Vec<bool>>> { [Some([true]), None, Some([false, true])] }
fn size(x: Option<Vec<bool>>) -> u64 { match x { Some(a) => a.len(), None => 0 } }
fn work() -> u64 {
    let mut v = rows();
    let mut seen = 0;
    for x in v {
        v[2] = Some([true, true, true]);
        seen = seen * 10 + size(x);
    }
    seen * 10 + size(v[2])
}";
    runs_without_element_leaks(items, "1023");
}

#[test]
fn nested_rows_outlive_map_replacement_and_clear() {
    let items = "fn grid(flag: bool) -> Vec<Vec<bool>> { [[flag], [false, flag]] }
fn work() -> u64 {
    let mut m = Map<u64, Vec<Vec<bool>>>.new();
    m.set(1, grid(true));
    let original = m.get(1);
    m.set(1, grid(false));
    let current = m.get(1);
    m.clear();
    let a = original[1];
    let b = current[1];
    if a[1] && !b[1] { original[0].len() + b.len() } else { 0 }
}";
    runs_without_element_leaks(items, "3");
}

#[test]
fn a_vector_literal_drops_holder_fields_in_declaration_order() {
    resource_drops(
        "struct Holder { z: Res, a: Res }",
        "let h = new Holder { z: res(1), a: res(2) };
        let v = [h];
        Log.insert(9);",
        "912",
    );
}

#[test]
fn a_vector_declares_the_effects_of_its_elements_fields() {
    let source = format!(
        "{RESOURCE}
struct Holder {{ r: Res }}
fn f() {{ let v = Vec<Holder>.new(); }}
fn main() -> u64 {{ 1 }}"
    );
    refused(&source, "UNDECLARED_EFFECT");
}

#[test]
fn a_vector_can_hold_nested_plain_structs() {
    let plain = "struct Item { id: u64 }
struct Holder { r: Item }
fn main() -> u64 { let v = [new Holder { r: new Item { id: 7 } }]; v[0].r.id }";
    runs(plain, ALL, "7");
}

#[test]
fn an_index_counts_elements_and_not_words() {
    for (body, fault) in [
        ("k(v[z + 3])", "Vec index 3 out of bounds (len=3)"),
        (
            "v[z + 3] = Shape.Empty; 1",
            "Vec set index 3 out of bounds (len=3)",
        ),
        // Times the two words of an element this is 2.
        (
            "k(v[z + 9223372036854775809])",
            "Vec index 9223372036854775809 out of bounds (len=3)",
        ),
        (
            "v.reserve(z + 9223372036854775809); 1",
            "Vec capacity overflow",
        ),
    ] {
        let source = format!(
            "enum Shape {{ Square {{ side: u64 }}, Empty }}
fn k(s: Shape) -> u64 {{ match s {{ Shape.Square as q => q.side, Shape.Empty => 0 }} }}
fn f(z: u64) -> u64 {{
    let mut v = [Shape.Empty, new Shape.Square {{ side: 5 }}, Shape.Empty];
    {body}
}}
fn main() -> u64 {{ f(0) }}"
        );
        for args in ALL {
            let exit = if args[0] == "run" { 1 } else { 102 };
            let (out, err) = cli(&source, args, exit);
            assert!((out + &err).contains(fault), "{args:?}: {body}\n{err}");
        }
        engines::traps(&source);
    }
}

#[test]
fn saved_bool_rows_survive_replacement_on_wasm() {
    let program = "fn rows() -> Vec<Vec<bool>> { [[true], [false]] }
fn read(row: Vec<bool>) -> u64 { if row[0] { 1 } else { 2 } }
fn main() -> u64 {
    let mut v = rows();
    let first = v[0];
    let second = v.get(1);
    v[0] = [false];
    v.set(1, [true]);
    read(first) * 1000 + read(second) * 100 + read(v[0]) * 10 + read(v.get(1))
}";
    engines::agree(program, 1221);
}

#[test]
fn a_vector_of_enums_runs_on_wasm_and_builds_for_wasi_and_split() {
    let program = "enum E { X { n: u64 }, Y }
fn made() -> Vec<E> { [E.Y, new E.X { n: 1 }] }
fn read(e: E) -> u64 { match e { E.X as x => x.n, E.Y => 0 } }
fn main() -> u64 {
    let mut v = made();
    v.push(E.Y);
    v[0] = new E.X { n: 4 };
    v.set(2, new E.X { n: 2 });
    read(v[0]) * 100 + read(v.get(1)) * 10 + read(v[2])
}";
    engines::agree(program, 412);
    for target in ["wasm", "wasi"] {
        cli(program, &["build", "--target", target], 0);
    }
    cli(
        &program.replace("fn main", "@client fn show"),
        &["split"],
        0,
    );
}

#[test]
fn what_is_not_supported_is_an_error_before_the_program_runs() {
    let items = "enum E { X { n: u64 }, Y }
fn made() -> Vec<E> { [E.Y, new E.X { n: 1 }] }";
    for call in [
        "pop()",
        "clear()",
        "sort()",
        "reverse()",
        "sum()",
        "bytes()",
        "slice(0, 1)",
        "contains(E.Y)",
        "map(|x| x)",
        "filter(|x| true)",
        "fold(0, |a, x| a)",
        "any(|x| true)",
    ] {
        let source = format!("{items}\nfn main() -> u64 {{ let mut v = made(); v.{call}; 1 }}");
        refused(&source, "UNKNOWN_METHOD");
    }
    for vector in [
        "let mut v = Vec<R>.new();",
        "let mut v: Vec<R> = Vec.new();",
        "let mut v: Vec<R> = Vec.with_capacity(2);",
    ] {
        let source = format!(
            "table T {{ n: u64 }}
struct R {{ n: u64, row: Vec<u64> }}
impl Drop for R {{ fn drop(self) uses {{ T }} {{ T.insert(self.n); }} }}
fn main() -> u64 uses {{ T }} {{ {vector} v.push(new R {{ n: 1, row: [2] }}); v.len() }}"
        );
        refused(&source, "DROP_IN_VEC");
    }
}
