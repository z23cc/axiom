//! A map has keys that every engine can compare, and only keys of its own type.
use crate::engines;
use axiom::superopt::apply_diagnostic_patches;
use engines::{ALL, ENGINES};

const DECLS: &str = "module m
struct K { a: u64, b: u64 }
enum C { R, G }
type F = f64;
struct Box<T> { m: Map<T, u64> }
struct S { m: Map<u64, u64> }";

fn runs(body: &str, value: &str) {
    engines::runs(&program(body), ENGINES, value);
}

fn program(body: &str) -> String {
    format!("{DECLS}\nfn main() -> u64 {{ {body} }}")
}

#[test]
fn a_key_that_an_engine_cannot_compare_is_refused() {
    for key in [
        "f64",
        "f32",
        "F",
        "K",
        "C",
        "Vec<u64>",
        "Map<u64, u64>",
        "str | u64",
        "Tainted<f64>",
    ] {
        for body in [
            format!("let mut v = Map<{key}, u64>.new(); v.len()"),
            format!("let mut v: Map<{key}, u64> = Map.new(); v.len()"),
        ] {
            let out = engines::refused(&program(&body), "UNSUPPORTED_MAP_KEY");
            assert!(out.contains("the keys of a Map cannot"), "{body}\n{out}");
        }
    }
    for items in [
        "fn f<T>(a: T) -> u64 { let mut v = Map<T, u64>.new(); v[a] = 5; v.len() }
         fn main() -> u64 { f(1) + f(1.5) }",
        "fn main() -> u64 { let b = new Box<f64> { m: Map<u64, u64>.new() }; b.m.len() }",
        "fn f() -> Map<f64, u64> { Map<f64, u64>.new() }
         fn main() -> u64 { f().len() }",
    ] {
        engines::refused(&format!("{DECLS}\n{items}"), "UNSUPPORTED_MAP_KEY");
    }
}

#[test]
fn an_untyped_map_is_not_a_map_of_strings() {
    let source = program(
        "let mut v: Map<str, u64> = Map.new();
         v[\"a\"] = 7; v[\"b\"] = 9; v.len() * 100 + v.get_or(\"a\", 0)",
    );
    let out = engines::refused(&source, "UNSUPPORTED_MAP_KEY");
    assert!(out.contains("write `Map<str,u64>.new()`"), "{out}");
    let fixed = apply_diagnostic_patches(&source).unwrap();
    assert_eq!(fixed.remaining_errors, 0, "{}", fixed.patched_source);
    engines::runs(&fixed.patched_source, ENGINES, "207");
}

#[test]
fn a_key_of_another_type_is_refused() {
    let map = |ty: &str, body: &str| format!("let mut v = Map<{ty}, u64>.new(); {body}");
    for body in [
        map("u64", "v[\"a\"] = 1; v.len()"),
        map("u64", "v.get_or(\"a\", 0)"),
        map("u64", "if v.has(true) { 1 } else { 2 }"),
        map("str", "if v.remove(3) { 1 } else { 2 }"),
        map("str", "v.get_or(3, 0)"),
        map("bool", "v[1] = 5; v.len()"),
        map("str", "let t = taint(\"a\"); v[t] = 1; v.len()"),
        "let mut v = Map<u64, u64>.new(); v[1.5] = 5; v.len()".into(),
        "let mut s = new S { m: Map<u64, u64>.new() }; s.m[\"a\"] = 1; s.m.len()".into(),
        "let mut b = new Box<str> { m: Map<str, u64>.new() }; b.m.get_or(1, 0)".into(),
    ] {
        let out = engines::refused(&program(&body), "TYPE_MISMATCH");
        assert!(out.contains("Map key type mismatch"), "{body}\n{out}");
    }
}

#[test]
fn every_engine_finds_the_same_keys() {
    for (body, value) in [
        (
            "let mut v = Map<bool, u64>.new(); v[true] = 7; v[false] = 9;
             v.get_or(true, 0) * 100 + v.len() * 10 + v.get_or(1 == 2, 0)",
            "729",
        ),
        (
            "let mut v = Map<i64, u64>.new(); v[-1] = 7; v[1] = 9;
             let a = if v.has(-2) { 1 } else { 0 }; v.get_or(-1, 0) * 100 + v.len() * 10 + a",
            "720",
        ),
        (
            "let mut v = Map<str, u64>.new(); v[\"a\"] = 7; v[Str.concat(\"b\", \"c\")] = 9;
             let gone = if v.remove(\"a\") { 1 } else { 0 };
             v.get_or(\"bc\", 0) * 100 + v.len() * 10 + gone",
            "911",
        ),
        (
            "let mut v = Map<u64, u64>.new(); v.get_or(3, 0) = 7; v[4] = 9; v.len() * 100 + v.get_or(3, 0)",
            "207",
        ),
        (
            "let mut v = Map<str, u64>.new(); v[\"a\"] = 7; v[\"b\"] = 9; v.len() * 100 + v.get_or(\"a\", 0)",
            "207",
        ),
        (
            "let mut v = Map<str, u64>.new(); v[\"a\"] = 7;
             let k = taint(\"a\"); if v.has(k) { v.get_or(k, 0) } else { 1 }",
            "7",
        ),
        (
            "let mut v: Map<u8, u64> = Map<u8, u64>.new(); let mut w = Map<i32, u64>.new();
             v[200] = 7; w[-2] = 9; if w.has(2) { 1 } else { v.get_or(200, 0) * 10 + w.get_or(-2, 0) }",
            "79",
        ),
        (
            "let mut b = new Box<str> { m: Map<str, u64>.new() };
             b.m[\"a\"] = 3; b.m[\"b\"] = 4; b.m.len() * 10 + b.m.get_or(\"a\", 0)",
            "23",
        ),
    ] {
        runs(body, value);
    }
    for (items, value) in [
        (
            "type Name = str;
             fn main() -> u64 {
               let mut v = Map<Name, u64>.new(); v[\"a\"] = 7; v[\"b\"] = 9; v.len() * 100 + v.get_or(\"a\", 0)
             }",
            "207",
        ),
        (
            "fn f<T>(a: T, b: T) -> u64 {
               let mut v = Map<T, u64>.new(); v[a] = 5; v[b] = 6; v.len() * 10 + v.get_or(b, 0)
             }
             fn main() -> u64 { f(\"x\", \"y\") * 100 + f(true, false) }",
            "2626",
        ),
    ] {
        engines::runs(&format!("{DECLS}\n{items}"), ENGINES, value);
    }
    engines::runs(
        "module m
         table User { n: u64 }
         fn main() -> u64 uses { User } {
           let a = User.insert(5); let b = User.insert(6);
           let mut v = Map<Key<User>, u64>.new(); v[a] = 3; v[b] = 4;
           v.len() * 100 + v.get_or(a, 0) * 10 + v.get_or(b, 0)
         }",
        &[&["run"]],
        "234",
    );
}

const TABLES: &str = "table U { n: u64, s: str }
table V { i: i64, f: f64, b: bool }
struct R { n: u64, s: str }
@gpu fn one(x: u64) -> u64 { x + 1 }
@gpu fn two(x: u64, y: u64) -> u64 { x * 10 + y }
@gpu fn mixed(x: u64, y: f64) -> u64 { x }";

/// `W` is only for the checker and the interpreter: not every engine has a column of vectors.
fn no_row(code: &str, words: &str, body: &str) {
    let source = format!(
        "module m\n{TABLES}\ntable W {{ k: Key<U>, v: Vec<str> }}
         fn main() -> u64 uses {{ U, V, W, Gpu }} {{ {body} }}"
    );
    engines::no_check(&source, code, words);
}

#[test]
fn insert_takes_a_value_for_each_column() {
    for (column, body) in [
        ("column 'U.n'", "let k = U.insert(\"abc\", \"b\"); U.len()"),
        ("column 'U.s'", "let k = U.insert(1, 2); U.len()"),
        (
            "column 'U.n'",
            "let k = U.insert(secret(5), \"b\"); U.len()",
        ),
        ("column 'V.i'", "let k = V.insert(1.5, 1.5, true); V.len()"),
        ("column 'V.f'", "let k = V.insert(1, 2, true); V.len()"),
        ("column 'V.b'", "let k = V.insert(1, 1.5, 1); V.len()"),
        (
            "column 'W.k'",
            "let j = V.insert(1, 1.5, true); let k = W.insert(j, [\"a\"]); W.len()",
        ),
        (
            "a `Vec<str>` holds str",
            "let u = U.insert(1, \"a\"); let k = W.insert(u, [5]); W.len()",
        ),
    ] {
        no_row("TYPE_MISMATCH", column, body);
    }
    for body in [
        "let k = U.insert(new R { n: 1, s: \"a\" }); U.len()",
        "let k = U.insert(1); U.len()",
    ] {
        no_row("ARG_COUNT_MISMATCH", "but got 1 arguments", body);
    }
    // The first row of a table that points to its own rows has only its number.
    engines::runs(
        "module m
         table Node { n: u64, up: Key<Node> }
         fn main() -> u64 uses { Node } {
           let root = Node.insert(5, 0); let leaf = Node.insert(6, root);
           Node[root].n * 10 + Node[leaf].n
         }",
        ENGINES,
        "56",
    );
}

#[test]
fn an_operation_on_a_column_takes_only_columns_it_can_compute() {
    for (words, body) in [
        ("`sum` cannot take column 'U.s'", "U.sum(s)"),
        ("`sum` cannot take column 'V.f'", "V.sum(f)"),
        ("`sum` cannot take column 'V.b'", "V.sum(b)"),
        ("takes the name of a column", "U.sum(1)"),
        (
            "`add_all` cannot take column 'U.s'",
            "U.add_all(s, 1); U.len()",
        ),
        (
            "`add_all` cannot take column 'V.f'",
            "V.add_all(f, 1); V.len()",
        ),
        (
            "`add_all` of Table takes u64 here",
            "U.add_all(n, \"a\"); U.len()",
        ),
        (
            "`map_gpu` cannot take column 'U.s'",
            "U.map_gpu(s, 2, 0); U.len()",
        ),
        (
            "`map_reduce_sum_gpu` cannot take column 'V.f'",
            "V.map_reduce_sum_gpu(f, 2, 0)",
        ),
        (
            "`gpu_apply` cannot take column 'U.s'",
            "U.gpu_apply(s, one); U.len()",
        ),
        (
            "'y' of 'two' expects u64",
            "U.gpu_apply(n, two, \"a\"); U.len()",
        ),
        (
            "'y' of 'mixed' expects f64",
            "U.gpu_apply(n, mixed, \"a\"); U.len()",
        ),
    ] {
        no_row("TYPE_MISMATCH", words, body);
    }
    for (words, body) in [
        ("'two' takes 2 arguments", "U.gpu_apply(n, two); U.len()"),
        ("'one' takes 1 arguments", "U.gpu_apply(n, one, 5); U.len()"),
        (
            "'one' takes 1 arguments",
            "U.gpu_apply2(n, n, one); U.len()",
        ),
    ] {
        no_row("ARG_COUNT_MISMATCH", words, body);
    }
}

#[test]
fn a_row_is_read_with_a_key_of_its_table() {
    let rows = "let k = U.insert(5, \"a\"); let j = V.insert(1, 1.5, true);";
    for (found, body) in [
        ("str", "U[\"a\"].n"),
        ("f64", "U[0.0].n"),
        ("bool", "U[true].n"),
        ("i64", "U[-1].n"),
        ("i64", "let i: i64 = 0; U[i].n"),
        ("Secret<owner, u64>", "U[secret(0)].n"),
        ("Tainted<u64>", "U[taint(0)].n"),
        ("Key<V>", "U[j].n"),
        ("Key<V>", "let r = U[j]; r.n"),
        ("str", "let g = |x| U[\"a\"].n + x; g(1)"),
        (
            "Key<U>",
            "let w = W.insert(k, [\"a\"]); if V[W[w].k].b { 1 } else { 0 }",
        ),
    ] {
        let words = format!("found {found}");
        no_row("KEY_TYPE_MISMATCH", &words, &format!("{rows} {body}"));
    }
    for item in [
        "fn f(j: Key<V>) -> u64 uses { U } { U[j].n }",
        "fn f(j: Key<V>) -> u64 uses { U } requires { U[j].n > 0 } { 1 }",
    ] {
        let source = format!("module m\n{TABLES}\n{item}\nfn main() -> u64 {{ 1 }}");
        engines::no_check(
            &source,
            "KEY_TYPE_MISMATCH",
            "expected Key<U>, found Key<V>",
        );
    }
}

// Only the interpreter and the LLVM backend have the operations of the GPU.
const GPU_ENGINES: &[&[&str]] = &[
    &["run"],
    &["build", "--target", "native", "-o", "./prog", "--run"],
];

#[test]
fn a_table_column_and_a_local_value_can_share_a_name() {
    let source = "module m
        table T { n: u64 }
        fn main() -> u64 uses { T, Gpu } {
            let n = 7;
            let k = T.insert(n);
            T.map_gpu(n, n, 0);
            T.sum(n)
        }";
    engines::runs(source, GPU_ENGINES, "49");
}

#[test]
fn table_operations_keep_both_columns_when_a_local_is_renamed() {
    let source = "module m
        table T { a: u64, b: u64 }
        @gpu fn combine(x: u64, y: u64) -> u64 { x * 10 + y }
        fn main() -> u64 uses { T, Gpu } {
            let a = 2;
            let b = 3;
            let k = T.insert(a, b);
            if a == 2 {
                let b = 5;
                T.add_all(b, b);
            }
            T.gpu_apply2(a, b, combine);
            T.gpu_apply(a, combine, b);
            T.map_reduce_sum_gpu(a, a, b)
        }";
    engines::runs(source, GPU_ENGINES, "569");
}

#[test]
fn a_table_works_with_values_of_its_columns() {
    let items = format!(
        "{TABLES}
         type Row = Key<U>;
         fn own(k: Key<U>) -> u64 uses {{ U }} {{ U[k].n }}
         fn row(k: Row) -> u64 uses {{ U }} {{ U[k].n }}
         fn any<K>(k: K) -> u64 uses {{ U }} {{ U[k].n }}"
    );
    // Wasm has no tables.
    let columns = [
        (
            "U.clear(); let k = U.insert(5, \"ab\"); U[k].n * 10 + U[k].s.len()",
            52,
        ),
        (
            "let k = V.insert(-3, 1.5, true); if V[k].i == -3 && V[k].f == 1.5 && V[k].b { 1 } else { 0 }",
            1,
        ),
        (
            "let n: u64 = 7; let k = V.insert(I64.from_bits(n), 1.5, false); if V[k].i == 7 { 1 } else { 0 }",
            1,
        ),
        (
            "V.clear(); let a = V.insert(5, 1.5, true); let b = V.insert(-6, 1.5, true); if I64.from_bits(V.sum(i)) == -1 { 1 } else { 0 }",
            1,
        ),
        (
            "U.clear(); let a = U.insert(5, \"a\"); let b = U.insert(6, \"b\"); let n = 2; U.add_all(n, n); U.sum(n)",
            15,
        ),
        (
            "U.clear(); V.clear(); U.fill_seq(3, 5); V.fill_seq(4, 5); U.len() * 10 + V.len()",
            34,
        ),
        (
            "U.clear(); let k = U.insert(5, \"a\"); own(k) * 1000 + row(k) * 100 + any(k) * 10 + any(0)",
            5555,
        ),
        (
            "U.clear(); let a = U.insert(5, \"a\"); let b = U.insert(6, \"a\"); let mut t = 0; for i in 0..U.len() { t = t * 10 + U[i].n; } t",
            56,
        ),
    ];
    let source = engines::all_cases(&items, "U, V", &columns);
    engines::runs(&source, engines::ALL, "8");

    let gpu = [
        (
            "U.clear(); let a = U.insert(5, \"a\"); U.gpu_apply(n, one); U.gpu_apply(n, two, 3); U.sum(n)",
            63,
        ),
        (
            "U.clear(); let a = U.insert(5, \"a\"); U.gpu_apply2(n, n, two); U.sum(n)",
            55,
        ),
        (
            "U.clear(); let a = U.insert(5, \"a\"); U.map_gpu(n, 2, 1); U.map_reduce_sum_gpu(n, 2, 0)",
            22,
        ),
    ];
    let source = engines::all_cases(&items, "U, V, Gpu", &gpu);
    engines::runs(&source, GPU_ENGINES, "3");
}

#[test]
fn an_untyped_vector_holds_the_elements_of_its_place() {
    for (body, value) in [
        (
            "let mut v: Vec<str> = []; v.push(\"abc\"); v.push(\"b\"); v.len() * 100 + v[0].len()",
            "203",
        ),
        (
            "let mut v: Vec<f64> = []; v.push(1.5); v.push(2.5); if v[0] + v[1] == 4.0 { 1 } else { 0 }",
            "1",
        ),
        (
            "let mut v: Vec<str> = []; v.push(\"abc\"); v = []; v.push(\"de\"); v.len() * 10 + v[0].len()",
            "12",
        ),
        (
            "let mut v: Vec<K> = []; v.push(new K { a: 1, b: 2 }); v.push(new K { a: 3, b: 4 }); v[1].b * 10 + v[0].a",
            "41",
        ),
    ] {
        runs(body, value);
    }
    engines::runs(
        "module m
         struct N { names: Vec<str> }
         fn mk() -> Vec<str> { [] }
         fn main() -> u64 {
           let mut v = mk(); v.push(\"abc\");
           let mut n = new N { names: [] }; n.names.push(\"ab\");
           v[0].len() * 10 + n.names[0].len()
         }",
        ENGINES,
        "32",
    );
}

/// `all` puts the order of a map through replacements, removals and growth.
const ORDER: &str = "
/// The keys and the values of `m` are these, in this order.
fn has(m: Map<KEY, u64>, keys: Vec<u64>, values: Vec<u64>) -> bool {
    let k = m.keys();
    let v = m.values();
    if k.len() != keys.len() || v.len() != values.len() { return false; }
    for i in 0..keys.len() { if number(k[i]) != keys[i] || v[i] != values[i] { return false; } }
    true
}
fn replaced() -> bool {
    let mut m = Map<KEY, u64>.new();
    m[key(50)] = 1; m[key(3)] = 2; m[key(1000003)] = 3; m[key(17)] = 4;
    m[key(3)] = 9;
    if !has(m, [50, 3, 1000003, 17], [1, 9, 3, 4]) { return false; }
    let gone = m.remove(key(50));
    m[key(50)] = 5;
    gone && has(m, [3, 1000003, 17, 50], [9, 3, 4, 5])
}
fn grown() -> bool {
    let mut m = Map<KEY, u64>.new();
    let mut keys: Vec<u64> = [];
    let mut values: Vec<u64> = [];
    for i in 0..1000 {
        let k = i * 7919 % 1009;
        m[key(k)] = i; keys.push(k); values.push(i);
    }
    has(m, keys, values)
}
fn queue() -> bool {
    let mut m = Map<KEY, u64>.new();
    for i in 0..20000 {
        m[key(i)] = i * 2;
        if i >= 10 { let _gone = m.remove(key(i - 10)); }
    }
    let mut keys: Vec<u64> = [];
    let mut values: Vec<u64> = [];
    for i in 19990..20000 { keys.push(i); values.push(i * 2); }
    has(m, keys, values)
}
fn all() -> u64 {
    if !replaced() { return 1; }
    if !grown() { return 2; }
    if !queue() { return 3; }
    42
}
fn main() -> u64 {
    let outside = all();
    if outside != 42 { return outside; }
    let mut inside = 0;
    arena { inside = all(); }
    if inside != 42 { return 10 + inside; }
    42
}";

#[test]
fn keys_and_values_keep_the_order_of_insertion() {
    for (key, make, number) in [
        ("u64", "n", "k"),
        ("str", "f\"{n}\"", "k.parse_u64().unwrap_or(0)"),
    ] {
        let helpers = format!(
            "module order
             fn key(n: u64) -> {key} {{ {make} }}
             fn number(k: {key}) -> u64 {{ {number} }}"
        );
        let source = helpers + &ORDER.replace("KEY", key);
        engines::runs(&source, ALL, "42");
    }
}
