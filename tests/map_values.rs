//! A map holds whole structs, tuples and enums, and frees them with their entries.
use crate::engines;
use crate::support;

use engines::{ALL, agree, traps};

/// `source` for a map with keys of the type `u64`, and for one with `str`.
fn for_each_key(source: &str, test: impl Fn(&str)) {
    for (ty, body) in [
        ("u64", "i"),
        ("str", "let mut b = StrBuf.new(); b.push_u64(i); b.as_str()"),
    ] {
        let source = source.replace("KEY", ty);
        test(&format!("{source}\nfn key(i: u64) -> {ty} {{ {body} }}"));
    }
}

#[test]
fn an_entry_holds_a_whole_struct_through_every_change() {
    let source = "module m
struct P { a: u64, b: u64 }
fn step(mut m: Map<KEY, P>, k: KEY) { let p = m[k]; m[k] = new P { a: p.b, b: p.a + p.b }; }
fn main() -> u64 {
    let mut m = Map<KEY, P>.new();
    for i in 0..150 { m[key(i)] = new P { a: i, b: i * 2 }; }
    for i in 0..150 { let p = m[key(i)]; if p.a != i || p.b != i * 2 || m.len() != 150 { return 1; } }
    let before = m[key(3)];
    m[key(3)] = new P { a: 0, b: 1 };
    for i in 0..20 { step(mut m, key(3)); }
    let after = m[key(3)];
    if before.a * 10 + before.b != 36 || after.a != 6765 || after.b != 10946 { return 2; }
    let there = m.get_or(key(5), new P { a: 70, b: 71 });
    let missing = m.get_or(key(500), new P { a: 70, b: 71 });
    if there.a * 100 + there.b != 510 || missing.a * 100 + missing.b != 7071 { return 3; }
    if m.get(key(6)).unwrap_or(new P { a: 1, b: 2 }).b != 12 || m.get(key(500)).is_some() { return 4; }
    if !m.remove(key(7)) || m.remove(key(7)) || m.has(key(7)) || m.len() != 149 || m[key(8)].b != 16 { return 5; }
    m.clear();
    if m.len() != 0 || m.has(key(8)) { return 6; }
    m[key(8)] = new P { a: 40, b: 2 };
    m[key(8)].a + m[key(8)].b
}";
    for_each_key(source, |source| agree(source, 42));
}

#[test]
fn an_entry_holds_a_tuple_an_enum_and_a_struct_that_owns_memory() {
    let source = r#"module m
struct P { a: u64, b: u64 }
struct S { n: u64, s: str, f: f64, b: bool }
struct V { n: u64, v: Vec<u64> }
enum E { A { p: P }, B { s: str }, C }
fn size(e: E) -> u64 { match e { E.A as a => a.p.a * a.p.b, E.B as b => b.s.len(), E.C => 9 } }
fn main() -> u64 {
    let mut t = Map<KEY, (u64, u64, u64)>.new();
    t[key(1)] = (0, 0, 0); t[key(1)] = (5, 6, 7);
    let (a, b, c) = t[key(1)];
    if a * 100 + b * 10 + c != 567 { return 1; }
    let mut e = Map<KEY, E>.new();
    e[key(1)] = E.C; e[key(2)] = new E.B { s: "hello" }; e[key(3)] = E.C; e[key(1)] = new E.A { p: new P { a: 3, b: 4 } };
    if size(e[key(1)]) * 100 + size(e[key(2)]) * 10 + size(e[key(3)]) != 1259 { return 2; }
    let mut o = Map<KEY, Option<u64>>.new();
    o[key(1)] = None; o[key(2)] = Some(5); o[key(1)] = Some(8); o[key(3)] = None;
    if o[key(1)].unwrap_or(1) * 100 + o[key(2)].unwrap_or(1) * 10 + o[key(3)].unwrap_or(1) != 851 { return 3; }
    let mut s = Map<KEY, S>.new();
    s[key(1)] = new S { n: 1, s: "a", f: 0.5, b: false }; s[key(1)] = new S { n: 2, s: "bcd", f: 1.5, b: true };
    let x = s[key(1)];
    if x.n * 10 + x.s.len() != 23 || x.f != 1.5 || !x.b { return 4; }
    let mut v = Map<KEY, V>.new();
    v[key(1)] = new V { n: 1, v: [3] }; v[key(1)] = new V { n: 2, v: [4, 6] };
    let y = v[key(1)];
    if y.n * 100 + y.v.len() * 10 + y.v[1] != 226 { return 5; }
    42
}"#;
    for_each_key(source, |source| agree(source, 42));
}

#[test]
fn an_arena_and_a_par_for_read_whole_entries() {
    let arena = r#"module m
struct P { a: u64, b: str }
fn main() -> u64 {
    let mut n = 0;
    for r in 0..20 {
        arena {
            let mut m = Map<KEY, P>.new();
            for i in 0..120 { m[key(i)] = new P { a: i + r, b: "abc" }; }
            let p = m[key(7)]; n += p.a + p.b.len();
            m.clear(); n += m.len();
        }
    }
    n
}"#;
    let par_for = "module m
struct P { a: u64, b: u64 }
fn main() -> u64 uses { Task } {
    let mut m = Map<KEY, P>.new();
    for i in 0..100 { m[key(i)] = new P { a: i, b: i * 3 }; }
    let mut s = 0;
    par_for i in 0..5000 reduce(+: s) { s += m[key(i % 100)].b; }
    s
}";
    for_each_key(arena, |source| agree(source, 390));
    for_each_key(par_for, |source| agree(source, 742500));
}

/// The largest memory of a process that this test program has started, in bytes.
fn peak_of_children() -> i64 {
    unsafe extern "C" {
        fn getrusage(who: i32, usage: *mut [i64; 18]) -> i32;
    }
    let mut usage = [0; 18];
    // SAFETY: a `struct rusage` is 144 bytes on macOS and Linux with 64 bits.
    assert_eq!(unsafe { getrusage(-1, &mut usage) }, 0);
    usage[4] * if cfg!(target_os = "macos") { 1 } else { 1024 }
}

/// `Mem.live_allocs` does not count the values of a map. Each of the four loops would leave 512 MB.
#[test]
fn an_entry_frees_its_value() {
    if crate::isolated::in_parent(an_entry_frees_its_value) {
        return;
    }
    let source = "module m
struct Q { a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64 }
struct R { a: Q, b: Q, c: Q, d: Q }
struct P { a: R, b: R, c: R, d: R }
fn q(n: u64) -> Q { new Q { a: n, b: n, c: n, d: n, e: n, f: n, g: n, h: n } }
fn r(n: u64) -> R { new R { a: q(n), b: q(n), c: q(n), d: q(n) } }
fn p(n: u64) -> P { new P { a: r(n), b: r(n), c: r(n), d: r(n) } }
fn made(k: KEY) -> Map<KEY, P> { let mut m = Map<KEY, P>.new(); m[k] = p(1); m }
fn main() -> u64 {
    let k = key(7);
    let mut m = Map<KEY, P>.new();
    let mut n = 0;
    for i in 0..500000 { m[k] = p(1); n += m[k].a.a.a; }
    for i in 0..500000 { m[k] = p(1); if m.remove(k) { n += 1; } }
    for i in 0..500000 { m[k] = p(1); m.clear(); n += 1 - m.len(); }
    for i in 0..500000 { let d = made(k); n += d[k].d.d.h; }
    n
}";
    for_each_key(source, |source| {
        engines::runs(source, &ALL[1..], "2000000");
        let peak = peak_of_children();
        assert!(peak < 400_000_000, "{peak} bytes: {source}");
    });
}

#[test]
fn a_key_that_is_not_there_has_a_value_only_for_a_word() {
    let words = r#"module m
fn main() -> u64 {
    let mut a = Map<KEY, u64>.new(); a[key(1)] = 5;
    let mut b = Map<KEY, bool>.new(); b[key(1)] = true;
    let mut c = Map<KEY, str>.new(); c[key(1)] = "a";
    if b.get_or(key(2), false) || c.get_or(key(2), "").len() != 0 { return 1; }
    a.get_or(key(2), 0) + 42
}"#;
    for_each_key(words, |source| agree(source, 42));

    for (ty, value, get) in [
        ("P", "new P { a: 1 }", "v.a"),
        ("E", "E.A", "match v { E.A => 1, E.B => 2 }"),
        ("Vec<u64>", "[1]", "v.len()"),
        ("Map<u64, u64>", "Map<u64, u64>.new()", "v.len()"),
    ] {
        let source = format!(
            "module m
struct P {{ a: u64 }}
enum E {{ A, B }}
fn main() -> u64 {{
    let mut m = Map<KEY, {ty}>.new(); m[key(1)] = {value};
    let v = m[key(2)]; {get}
}}"
        );
        for_each_key(&source, |source| {
            faults_without_the_key(source);
            traps(source);
        });
    }
}

fn faults_without_the_key(source: &str) {
    faults(source, 102, "the key is not in the map");
}

fn faults(source: &str, exit: i32, reason: &str) {
    for args in ALL {
        let exit = if args[0] == "run" { 1 } else { exit };
        let (out, err) = support::cli(source, args, exit);
        assert!(
            format!("{out}{err}").replace('_', " ").contains(reason),
            "{args:?}: {source}\n{out}{err}"
        );
    }
}

#[test]
fn a_zero_in_a_map_is_not_a_missing_key() {
    let first_row = "module m
table U { n: u64 }
fn main() -> u64 uses { U } {
    let mut m = Map<KEY, Key<U>>.new();
    m[key(1)] = U.insert(4); m[key(2)] = U.insert(5);
    let found = match m.get(key(1)) { Some(k) => U[k].n, None => 0 };
    U[m[key(1)]].n * 1000 + U[m[key(1)]].n * 100 + U[m[key(2)]].n * 10 + found
}";
    for_each_key(first_row, |source| engines::runs(source, ALL, "4454"));

    // A compiled program has no way to look into a `u64 | bool`.
    let union = "module m
fn word(n: u64) -> u64 | bool { if n < 9 { return n; } n == 10 }
fn seen(x: u64 | bool) -> u64 { 14 }
fn main() -> u64 {
    let mut m = Map<KEY, u64 | bool>.new();
    m[key(1)] = word(0); m[key(2)] = word(9); m[key(3)] = word(5);
    seen(m[key(READ)]) + seen(m[key(2)]) + seen(m[key(3)])
}";
    for_each_key(&union.replace("READ", "1"), |source| {
        engines::runs(source, ALL, "42");
    });
    for_each_key(&union.replace("READ", "4"), faults_without_the_key);
}

#[test]
fn a_lookup_sees_removed_and_moved_entries() {
    // The removed keys leave groups of 16 without an empty byte.
    let source = "module m
fn sum(m: Map<KEY, u64>, n: u64) -> u64 {
    let mut total = 0;
    for i in 0..n {
        let k = key(i);
        if m.has(k) { total += m[k] * 1000; }
        total += m.get_or(k, 7) + m.get(k).unwrap_or(2);
    }
    total
}
fn main() -> u64 {
    let mut m = Map<KEY, u64>.new();
    let mut total = sum(m, 3);
    for i in 0..400 {
        m[key(i)] = i;
        if i >= 9 { m.remove(key(i - 9)); }
        if i % 40 == 0 { total += sum(m, i + 40); }
    }
    if m.has(key(395)) { m.remove(key(395)); total += m.get_or(key(395), 1); }
    for i in 0..300 { m[key(i)] = 1; }
    total + sum(m, 420)
}";
    for_each_key(source, |source| agree(source, 19394770));
}

#[test]
fn a_changed_entry_is_written_where_it_was_found() {
    let source = "module m
fn grow(mut m: Map<KEY, u64>) -> u64 { for i in 50..400 { m[key(i)] = i; } 3 }
fn cut(mut m: Map<KEY, u64>, k: KEY) -> u64 { m.remove(k); 9 }
fn main() -> u64 {
    let mut m = Map<KEY, u64>.new();
    let k = key(1);
    let missing = m.get_or(k, 5);
    m[k] = missing;
    m[k] += 7; m[k] *= 4; m[k] /= 3; m[k] %= 10;
    let half = m[k] / 2 + m[k];
    m[k] += grow(mut m);
    let moved = m[k];
    m[k] = m[k] + cut(mut m, k);
    half * 100000 + moved * 1000 + m[k] * 10 + m.len() % 10
}";
    for_each_key(source, |source| agree(source, 909181));
}

#[test]
fn a_missing_key_stops_before_a_wrong_number() {
    let missing = "module m
fn half(mut m: Map<KEY, u64>, z: u64) -> u64 { let k = key(2); m[k] /= z; m[k] }
fn main() -> u64 { let mut m = Map<KEY, u64>.new(); m[key(1)] = 8; half(mut m, m.len() - 1) }";
    for_each_key(missing, faults_without_the_key);
    let divided = missing.replace("key(2)", "key(1)");
    for_each_key(&divided, |source| faults(source, 101, "by zero"));

    // `z` is 64, and the other two changes of the entry find it again.
    let shifted = missing
        .replace("m[k] /= z;", "m[k] += 1; m[k] <<= z; m[k] += 1;")
        .replace("m.len() - 1", "m.len() * 64");
    for_each_key(&shifted, faults_without_the_key);
    let shifted = shifted.replace("key(2)", "key(1)");
    for_each_key(&shifted, |source| faults(source, 101, "overflow"));
    let right = shifted.replace("* 64", "* 3");
    for_each_key(&right, |source| engines::runs(source, ALL, "73"));

    let least = "module m
fn change(mut m: Map<KEY, i64>, d: i64) -> u64 {
    let k = key(1); m[k] -= 1; m[k] /= d; if m[k] < 0 { 1 } else { 2 }
}
fn main() -> u64 {
    let mut m = Map<KEY, i64>.new(); m[key(1)] = I64.MIN + 1; m[key(2)] = D; change(mut m, m[key(2)])
}";
    for_each_key(&least.replace("D;", "-1;"), |source| {
        faults(source, 101, "overflow");
    });
    for_each_key(&least.replace("D;", "-2;"), |source| {
        engines::runs(source, ALL, "2");
    });
}

#[test]
fn a_map_with_bool_keys_holds_whole_structs() {
    agree(
        "module m
struct P { a: u64, b: u64 }
fn main() -> u64 {
    let mut m = Map<bool, P>.new();
    m[true] = new P { a: 1, b: 2 }; m[false] = new P { a: 3, b: 4 }; m[true] = new P { a: 5, b: 6 };
    let t = m[true]; let f = m[false];
    (t.a * 1000 + t.b * 100 + f.a * 10 + f.b) * 10 + m.len()
}",
        56342,
    );
}

#[test]
fn a_map_of_an_enum_without_an_end_is_refused() {
    let source = "module m
enum L { N, C { t: L } }
fn main() -> u64 {
    let l = new L.C { t: L.N };
    let mut m = Map<u64, L>.new(); m[1] = l;
    match m[1] { L.N => 0, L.C as c => 1 }
}";
    // A compiler that runs out of its stack would end this test program too.
    let wasm: &[&str] = &["build", "--target", "wasm", "-o", "./m.wasm"];
    for args in ALL[1..].iter().chain([&wasm]) {
        let (_, err) = support::cli(source, args, 1);
        assert!(
            err.contains("recursive enum `L` has infinite size"),
            "{args:?}: {err}"
        );
    }
}

/// The keys would leave more than 512 MB.
#[test]
fn a_map_of_structs_frees_the_key_that_a_buffer_made() {
    if crate::isolated::in_parent(a_map_of_structs_frees_the_key_that_a_buffer_made) {
        return;
    }
    let source = r#"module m
struct P { a: u64, b: str }
fn main() -> u64 {
    let mut m = Map<str, P>.new();
    let mut n = 0;
    for i in 0..4000000 {
        let mut b = StrBuf.new();
        b.push_str("a key that is long enough to matter for the memory of this program, number ");
        b.push_str("and that takes more than one hundred and twenty-eight bytes of the heap: ");
        b.push_u64(i % 10);
        m[b.as_str()] = new P { a: i, b: "x" };
        n += m.len();
    }
    n
}"#;
    engines::runs(source, &ALL[1..], "39999955");
    let peak = peak_of_children();
    assert!(peak < 400_000_000, "{peak} bytes");
}

#[test]
fn an_entry_keeps_the_memory_of_a_variable_that_ends() {
    for (body, value) in [
        (
            "let mut m = Map<u64, Vec<u64>>.new();
             if true { let mut i: Vec<u64> = []; i.push(53); m[2] = i; }
             let none = junk(); m[2][0] * 10 + m[2].len() + none",
            531,
        ),
        (
            "let mut m = Map<u64, V>.new();
             for i in 0..5 { let mut w: Vec<u64> = []; w.push(i + 10); let s = new V { n: i, v: w }; m[i] = s; }
             let mut n = junk(); for i in 0..5 { n = n * 100 + m[i].v[0]; } n",
            1011121314,
        ),
        (
            "let mut m = Map<u64, (u64, Vec<u64>)>.new();
             for i in 0..5 { let s = (i, [i + 10]); m[i] = s; }
             let mut n = junk(); for i in 0..5 { n = n * 100 + m[i].1[0]; } n",
            1011121314,
        ),
        (
            "let mut m = Map<u64, Vec<u64>>.new(); let mut s = Map<u64, V>.new();
             for i in 0..3 { fill(mut m, i + 10); fill_struct(mut s, i + 20); }
             let mut n = junk();
             for i in 0..3 { n = (n * 100 + m[i + 10][0]) * 100 + s[i + 20].v[0]; } n",
            102011211222,
        ),
        (
            "let mut h = new H { m: Map<u64, u64>.new(), s: Map<u64, V>.new() };
             for k in 0..3 {
                 let mut i: Vec<u64> = []; i.push(k + 50); h.m[k] = i;
                 let s = new V { n: k, v: [k + 60] }; h.s[k] = s;
             }
             let mut n = junk();
             for k in 0..3 { n = (n * 100 + h.m[k][0]) * 100 + h.s[k].v[0]; } n",
            506051615262,
        ),
    ] {
        let source = format!(
            "module m
struct V {{ n: u64, v: Vec<u64> }}
struct H {{ m: Map<u64, Vec<u64>>, s: Map<u64, V> }}
fn fill(mut m: Map<u64, Vec<u64>>, k: u64) {{ let mut i: Vec<u64> = []; i.push(k); m[k] = i; }}
fn fill_struct(mut m: Map<u64, V>, k: u64) {{ let s = new V {{ n: k, v: [k] }}; m[k] = s; }}
fn junk() -> u64 {{ let mut n = 0; for i in 0..50 {{ let z: Vec<u64> = [9, 9]; n += z.len(); }} n - 100 }}
fn main() -> u64 {{ {body} }}"
        );
        agree(&source, value);
    }
}

#[test]
fn a_compiled_program_names_the_line_that_asks_for_a_vector_of_structs() {
    let source = "module m
struct P { a: u64, b: u64 }
fn main() -> u64 {
    let mut m = Map<KEY, P>.new();
    m[key(1)] = new P { a: 6, b: 7 };
    m.values().len() + 41
}";
    let message = "line 6: a compiled program has no vector of `P`; read the values with `[]`";
    for_each_key(source, |source| {
        engines::runs(source, &ALL[..1], "42");
        for args in &ALL[1..] {
            let (_, err) = support::cli(source, args, 1);
            assert!(err.contains(message), "{args:?}: {source}\n{err}");
        }
        let module = axiom::parser::parse_module(source).unwrap();
        let err = axiom::codegen_wasm::emit_wasm_module(&module, &Default::default()).unwrap_err();
        assert!(err.contains(message), "Wasm: {source}\n{err}");
    });
}

#[test]
fn word_containers_check_each_byte() {
    for body in [
        "let mut m = Map<u64,u8>.new(); m[1] = 256; m.len()",
        "let mut m = Map<u64,u8>.new(); let n = 255; m[1] = n + 1; m.len()",
        "let mut m = Map<u8,u64>.new(); m[256] = 1; m.len()",
        "let mut m = Map<u8,u64>.new(); let n = 255; m[n + 1] = 1; m.len()",
        "let c = Channel<u8>.new(); c.send(256); c.recv()",
        "let c = Channel<u8>.new(); let n = 255; c.send(n + 1); c.recv()",
    ] {
        let source = format!("module m fn main() -> u64 uses {{ Task }} {{ {body} }}");
        let (out, _) = support::cli(&source, &["check"], 2);
        assert!(out.contains("refinement_violated(u8)"), "{body}\n{out}");
    }
    let literal = "module m fn main() -> u64 { let m = new Map<u64,u8> { 1: 256 }; m.len() }";
    let (out, err) = support::cli(literal, &["run"], 1);
    assert!(format!("{out}{err}").contains("self <= 255"), "{out}{err}");
}

#[test]
fn byte_histograms_and_lookup_defaults_use_words() {
    agree(
        "module m
    fn count(k: u8) -> u64 {
        let mut m = Map<u8,u8>.new();
        m[k] = k;
        m[k] = m.get_or(k, 0) % 255 + 1;
        m.get_or(k, 70000) + m.get_or(256, 70000)
    }
    fn main() -> u64 { count(7) }",
        70008,
    );
}

#[test]
fn map_snapshots_expand_plain_aliases() {
    agree(
        "module m type N = u64; type Id = N;
    fn main() -> u64 {
        let mut m = Map<N,Id>.new(); m[2] = 7;
        let k: Vec<u64> = m.keys(); let v: Vec<u64> = m.values();
        k[0] + v[0]
    }",
        9,
    );
}
