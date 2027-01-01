//! `Secret` and `Tainted` guard values in the checker, and change nothing when a program runs.
use crate::engines;
use crate::support;
use engines::ENGINES;

const DECLS: &str = "module m
struct P<T> { v: T }
struct Pair { v: u64, w: u64 }";

fn runs(items: &str, engines: &[&[&str]], value: &str) {
    engines::runs(&format!("{DECLS}\n{items}"), engines, value);
}

fn refused(items: &str, code: &str) {
    engines::refused(&format!("{DECLS}\n{items}"), code);
}

#[test]
fn a_secret_cannot_be_printed_through_another_type() {
    for body in [
        "let q = new P<Secret<owner, u64> | str> { v: s }; Console.print(\"x\", q.v);",
        "let x: Secret<owner, u64> | str = s; Console.print(\"x\", x);",
        "let mut v: Vec<Secret<owner, u64>> = []; v.push(s); for x in v { Console.print(\"x\", x); }",
        "let c = |x| s; Console.print(\"x\", c(1));",
    ] {
        refused(
            &format!(
                "fn main() -> u64 uses {{ Console }} {{ let s: Secret<owner, u64> = secret(17); {body} 1 }}"
            ),
            "INFO_FLOW_SECRET_LEAK",
        );
    }
    refused(
        "fn f(x: Vec<Secret<owner, u64>> | Vec<str>) -> u64 uses { Console } { Console.print(\"x\", x[0]); 2 }
         fn main() -> u64 { 1 }",
        "TYPE_MISMATCH",
    );
    runs(
        "fn main() -> u64 uses { Console } {
           let x: Secret<owner, u64> | str = secret(17); let y: u64 | str = audit declassify(x);
           let z: Secret<owner, u64> = secret(17); Console.print(\"z\", audit declassify(z));
           let mut v: Vec<Secret<owner, u64>> = []; v.push(secret(4));
           let mut t = 0; for s in v { t += audit declassify(s); } t
         }",
        ENGINES,
        "4",
    );
}

#[test]
fn an_element_does_not_lose_the_label_of_its_container() {
    for (ty, index) in [
        ("Secret<owner, Vec<u64>>", "0"),
        ("Secret<owner, Map<u64, u64>>", "0"),
        ("Hidden", "0"),
        ("Tainted<Vec<u64>>", "0"),
        ("Tainted<Map<str, u64>>", "\"a\""),
    ] {
        refused(
            &format!(
                "type Hidden = Secret<owner, Vec<u64>>;
                 fn f(v: {ty}) -> u64 {{ v[{index}] }} fn main() -> u64 {{ 1 }}"
            ),
            "TYPE_MISMATCH",
        );
    }
}

const SECRETS: &str = "struct U { k: Secret<owner, u64>, n: u64 }
    enum E { A { k: Secret<owner, u64> }, B }
    type Pin = Secret<owner, u64>;
    fn show<T>(x: T) uses { Console } { Console.print(x); }
    fn same<T>(a: T, b: T) -> bool { a == b }
    fn note<T>(a: T, b: T, mut out: Map<u64, bool>) { out[1] = a == b; }
    fn id<T>(a: T) -> T { a }";

fn with_secrets(body: &str) -> String {
    format!(
        "{SECRETS} fn main() -> u64 uses {{ AuditLog, Console }} {{
           let s: Secret<owner, u64> = secret(42); let q: Tainted<str> = taint(\"xy\"); {body} }}"
    )
}

#[test]
fn a_result_has_the_labels_of_what_it_depends_on() {
    const LEAK: &str = "INFO_FLOW_SECRET_LEAK";
    const TAINTED: &str = "INFO_FLOW_TAINTED_SINK";
    for (body, code) in [
        ("Console.print(s == 42); 1", LEAK),
        ("if s == 42 { 1 } else { 0 }", "COND_NOT_BOOL"),
        ("if [s] == [s] { 1 } else { 0 }", "COND_NOT_BOOL"),
        ("assert_eq(s, secret(1)); 1", LEAK),
        ("if [1, 42].contains(s) { 1 } else { 0 }", "COND_NOT_BOOL"),
        (
            "let m = Map<u64, u64>.new(); if m.has(s) { 1 } else { 0 }",
            "COND_NOT_BOOL",
        ),
        (
            "let m = Map<u64, u64>.new(); Console.print(m.get_or(s, 0)); 1",
            LEAK,
        ),
        (
            "let mut m = Map<u64, u64>.new(); m[42] = 7; Console.print(m.get_or(s, 0)); 1",
            LEAK,
        ),
        (
            "let mut m = Map<u64, u64>.new(); m.remove(s); m.len()",
            "TYPE_MISMATCH",
        ),
        (
            "let mut m = Map<u64, Pin>.new(); m[1] = s; let v = m.values(); Console.print(v[0]); 1",
            LEAK,
        ),
        (
            "let mut m = Map<Pin, u64>.new(); m[s] = 1; let k = m.keys(); Console.print(k[0]); 1",
            LEAK,
        ),
        ("Console.print(new U { k: s, n: 1 }); 1", LEAK),
        ("Console.print(new E.A { k: s }); 1", LEAK),
        ("let t = (s, 1); Console.print(f\"{t}\"); 1", LEAK),
        ("Console.print(taint(s)); 1", LEAK),
        ("let x: Pin = s; Console.print(x); 1", LEAK),
        ("show(s); 1", LEAK),
        (
            "let f = |x| x == 42; if f(s) { 1 } else { 0 }",
            "COND_NOT_BOOL",
        ),
        ("(0..50).filter(|x| x == s).count()", "TYPE_MISMATCH"),
        ("AuditLog.record(f\"{q}a\"); 1", TAINTED),
        ("AuditLog.record(q.parse_u64().unwrap_or(0)); 1", TAINTED),
        ("AuditLog.record(f\"{(q, 1)}\"); 1", TAINTED),
    ] {
        for header in ["module m", DECLS] {
            engines::refused(&format!("{header}\n{}", with_secrets(body)), code);
        }
    }
    // Only a module with a generic type has the copies of its generic functions checked.
    for (body, of_call, of_copy) in [
        (
            "if same(s, secret(42)) { 1 } else { 0 }",
            "COND_NOT_BOOL",
            "RETURN_TYPE_MISMATCH",
        ),
        (
            "let mut out = Map<u64, bool>.new(); note(s, secret(42), mut out); 1",
            LEAK,
            "TYPE_MISMATCH",
        ),
    ] {
        for (header, code) in [("module m", of_call), (DECLS, of_copy)] {
            engines::refused(&format!("{header}\n{}", with_secrets(body)), code);
        }
    }
}

#[test]
fn a_match_on_a_tainted_value_gives_tainted_parts() {
    let items = "enum E { A { v: str }, B { n: u64 }, C }
        struct P { s: str, n: u64 }
        fn kind(e: Tainted<E>) -> u64 { match e { E.A as a => 1, E.B as b => sanitize(b.n), E.C => 3 } }";
    for body in [
        "match taint(new E.A { v: \"x\" }) { E.A as a => trust(a.v), _ => 0 }",
        "match (taint(\"x\"), 1) { (let t, _) => trust(t) }",
        "match taint((\"x\", 1)) { (let t, _) => trust(t) }",
        "match taint(\"x\") { let t => trust(t) }",
        "let p = taint(new P { s: \"x\", n: 1 }); trust(p.s)",
    ] {
        let source = format!(
            "module m\n{items}\nfn trust(s: str) -> u64 {{ 1 }}\nfn main() -> u64 {{ {body} }}"
        );
        engines::refused(&source, "INFO_FLOW_TAINTED_SINK");
    }
    let secret = "module m\nfn main() -> u64 { match secret(1) { 1 => 10, _ => 20 } }";
    engines::refused(secret, "TYPE_MISMATCH");
    engines::agree_all(
        items,
        "",
        &[
            ("match taint(1) { 1 => 10, 2..=5 => 20, _ => 30 }", 10),
            ("match taint(\"ab\") { \"ab\" => 1, _ => 2 }", 1),
            ("match taint(true) { true => 1, false => 2 }", 1),
            (
                "match taint((3, \"a\")) { (let n, \"a\") => sanitize(n), _ => 9 }",
                3,
            ),
            (
                "kind(new E.A { v: \"x\" }) * 100 + kind(new E.B { n: 2 }) * 10 + kind(E.C)",
                123,
            ),
            ("let p = taint(new P { s: \"x\", n: 4 }); sanitize(p.n)", 4),
        ],
    );
}

#[test]
fn a_declassified_result_runs_like_a_plain_one() {
    for (body, value) in [
        ("if audit declassify(s == 42) { 1 } else { 0 }", "1"),
        (
            "let u = new U { k: s, n: 3 }; Console.print(\"n\", u.n); if audit declassify(u.k == 41) { 1 } else { 0 }",
            "0",
        ),
        (
            "let mut m = Map<Pin, u64>.new(); m[secret(5)] = 7; let k = m.keys();
             audit declassify(m.get_or(secret(5), 0)) * 100 + m.len() * 10 + audit declassify(k[0])",
            "715",
        ),
        (
            "let b = audit declassify(id(s) == 42); if b { audit declassify(id(s)) } else { 0 }",
            "42",
        ),
        (
            "let n = sanitize(q.len()); if q.contains(\"x\") { n + 10 } else { n }",
            "12",
        ),
    ] {
        runs(&with_secrets(body), ENGINES, value);
    }
    runs(
        "fn f(a: Secret<owner, u64>) -> u64 requires { a == a } { 5 }
         fn main() -> u64 { f(secret(1)) }",
        ENGINES,
        "5",
    );
}

#[test]
fn containers_of_labelled_values_run_like_plain_ones() {
    for (ty, label, open) in [
        ("str", "", ""),
        ("Tainted<str>", "taint", ""),
        ("Secret<owner, str>", "secret", "audit declassify"),
    ] {
        runs(
            &format!(
                "fn main() -> u64 {{
                   let mut v = Map<{ty}, u64>.new();
                   v[{label}(f\"{{\\\"a\\\"}}b\")] = 7;
                   v[{label}(\"cd\")] = 9;
                   let absent = if {open}(v.has({label}(\"zz\"))) {{ 1 }} else {{ 0 }};
                   {open}(v.get_or({label}(\"ab\"), 0)) * 100 + v.len() * 10 + absent
                 }}"
            ),
            ENGINES,
            "720",
        );
    }
    runs(
        "fn main() -> u64 uses { Task } {
           let c = Channel<Tainted<Pair>>.new(4);
           c.send(taint(new Pair { v: 5, w: 6 })); c.send(taint(new Pair { v: 7, w: 8 }));
           let p = c.recv(); let q = c.recv(); let a = sanitize(p); let b = sanitize(q);
           a.v * 1000 + a.w * 100 + b.v * 10 + b.w
         }",
        ENGINES,
        "5678",
    );
}

#[test]
fn a_labelled_vector_runs_like_a_plain_one() {
    for (items, value) in [
        (
            "fn g(v: Tainted<Vec<u64>>) -> u64 { 1 } fn main() -> u64 { g(taint([1])) }",
            "1",
        ),
        (
            "fn main() -> u64 { let w = [1, 2]; let t = taint(w.clone()); let s = sanitize(t).clone(); s.len() }",
            "2",
        ),
        (
            "fn g(t: Tainted<Vec<u64>>) -> u64 { sanitize(t).len() } fn main() -> u64 { let w = [1, 2]; g(taint(w)) }",
            "2",
        ),
        (
            "fn f<A, B>(a: A, b: B, n: u64) -> i64 { if n == 0 { 1 } else { f(taint([n]), a, n - 1) } }
             fn main() -> i64 { f(1, true, 3) }",
            "1",
        ),
    ] {
        runs(items, ENGINES, value);
    }
    // A label does not hide a second name. A value with a label has no `clone`.
    for (code, hint) in [
        (
            "let w = [1, 2]; let t = taint(w);",
            "copy it with `w.clone()`",
        ),
        (
            "let t = taint([1, 2]); let s = sanitize(t);",
            "copy it with `sanitize(t).clone()`",
        ),
        (
            "let t = taint([1, 2]); let u = t; sanitize(t).len();",
            "use 't' itself, because a value with a label cannot be copied",
        ),
    ] {
        let out = engines::refused(&format!("fn main() {{ {code} }}"), "CONTAINER_ALIAS");
        assert!(out.contains(hint), "{code}\n{out}");
    }
}

#[test]
fn a_read_of_a_labelled_vector_names_the_method_of_the_source() {
    for (ty, call, method, hint) in [
        ("Secret<owner, Vec<u64>>", "v.get(0)", "get", "declassify"),
        ("Secret<owner, Vec<u64>>", "v.pop()", "pop", "declassify"),
        ("Tainted<Vec<u64>>", "v.get(0)", "get", "sanitize"),
    ] {
        let source = format!("module m\nfn f(mut v: {ty}) -> u64 {{ {call}.unwrap_or(1) }}");
        let out = engines::refused(&source, "INFO_FLOW_SECRET_LEAK");
        let message = format!("`{method}` cannot read a labelled value");
        assert!(out.contains(&message) && out.contains(hint), "{out}");
        assert!(!out.contains("__axiom_"), "{out}");
    }
}

#[test]
fn a_label_does_not_hide_who_owns_a_value() {
    for (items, code) in [
        (
            "struct R { v: u64 } impl Drop for R { fn drop(self) { let _v = self.v; } }
             fn main() -> u64 { let r = new R { v: 1 }; let s = taint(r); 1 }",
            "DROP_ALIAS",
        ),
        (
            "fn f(v: Vec<u64>) -> Tainted<Vec<u64>> { taint(v) } fn main() -> u64 { 1 }",
            "MVS_BORROW_ESCAPE_RETURN",
        ),
        (
            "fn main() -> u64 { let mut o: Vec<u64> = []; arena { let v = [1]; o = taint(v); } o.len() }",
            "ARENA_ESCAPE_VIOLATION",
        ),
    ] {
        refused(items, code);
    }
}

#[test]
fn a_generic_struct_can_hold_keys_of_the_table_that_it_names() {
    runs(
        "@server table Users { name: str, age: u64 }
         struct Ref<T> { k: Key<T>, all: Vec<Key<T>> }
         @server fn main() -> u64 uses { Users } {
           let k = Users.insert(\"a\", 4);
           let mut all: Vec<Key<Users>> = []; all.push(k);
           let r = new Ref<Users> { k, all };
           Users[r.k].age * 10 + r.all.len()
         }",
        &[&["run"]],
        "41",
    );
}

/// Programs with an alias, an alias of the alias and the written type for `$K` and `$S`.
/// They leave out `DECLS`, because a generic struct makes the checker expand each alias.
fn spellings(items: &str) -> [String; 3] {
    [
        ["K", "S"],
        ["K2", "S2"],
        ["Tainted<str>", "Secret<owner, u64>"],
    ]
    .map(|[tainted, secret]| {
        let items = items.replace("$K", tainted).replace("$S", secret);
        format!(
            "module m
             type K = Tainted<str>; type K2 = K; type S = Secret<owner, u64>; type S2 = S;
             {items}"
        )
    })
}

#[test]
fn an_alias_of_a_label_accepts_what_the_label_accepts() {
    for (items, value) in [
        (
            "fn f(k: $K) -> u64 { sanitize(k).len() } fn main() -> u64 { f(taint(\"ab\")) }",
            "2",
        ),
        (
            "fn f(s: $S) -> u64 { audit declassify(s) } fn main() -> u64 { f(secret(7)) }",
            "7",
        ),
        (
            "struct F { k: $K, s: $S }
             fn main() -> u64 { let f = new F { k: taint(\"ab\"), s: secret(8) }; audit declassify(f.s) }",
            "8",
        ),
    ] {
        for source in spellings(items) {
            engines::runs(&source, ENGINES, value);
        }
    }
}

#[test]
fn an_alias_of_a_label_refuses_what_the_label_refuses() {
    for (params, secret) in [
        ("", "mk()"),
        ("s: $S", "s"),
        ("p: F", "p.s"),
        ("v: Vec<$S>", "v[0]"),
        ("v: Option<$S>", "match v { Some(x) => x, None => mk(), }"),
        ("v: Map<str, $S>", "v.get_or(\"a\", 0)"),
        ("s: $S", "id(s)"),
        ("g: fn(u64) -> $S", "g(1)"),
    ] {
        for source in spellings(&format!(
            "struct F {{ s: $S }}
             fn mk() -> $S {{ secret(7) }}
             fn id<T>(x: T) -> T {{ x }}
             fn f({params}) -> u64 uses {{ Console }} {{ let x = {secret}; Console.print(x); 1 }}
             fn main() -> u64 {{ 1 }}"
        )) {
            engines::refused(&source, "INFO_FLOW_SECRET_LEAK");
        }
    }
    for (items, code) in [
        (
            "fn f(k: $K) -> u64 uses { AuditLog } { AuditLog.record(k) } fn main() -> u64 { 1 }",
            "INFO_FLOW_TAINTED_SINK",
        ),
        (
            "fn f(x: str) -> u64 { 1 } fn main() -> u64 { let k: $K = taint(\"a\"); f(k) }",
            "INFO_FLOW_TAINTED_SINK",
        ),
        (
            "fn f(s: $S) -> u64 { 1 } fn main() -> u64 { f(7) }",
            "TYPE_MISMATCH",
        ),
    ] {
        for source in spellings(items) {
            engines::refused(&source, code);
        }
    }
}

#[test]
fn a_type_parameter_hides_an_alias_of_a_label() {
    let alias = "type T = Secret<owner, u64>;";
    runs(
        &format!(
            "{alias}
             impl<T> P<T> {{ fn m(self) -> T {{ self.v }} }}
             fn id<T>(x: T) -> T {{ let y: T = x; y }}
             fn main() -> u64 {{ new P<u64> {{ v: id(4) }}.m() }}"
        ),
        ENGINES,
        "4",
    );
    let source = format!("module m\nimport std_collections;\n{alias} fn main() -> u64 {{ 1 }}");
    support::cli(&source, &["check"], 0);
}

#[test]
fn an_alias_of_a_label_keeps_its_condition() {
    let program = |text: &str| {
        format!(
            "module m
             type N = Tainted<str> where self.len() > 1;
             fn f(k: N) -> u64 {{ 5 }}
             fn main() -> u64 {{ f(taint(\"{text}\")) }}"
        )
    };
    engines::runs(&program("ab"), ENGINES, "5");
    let (out, _) = support::cli(&program("a"), &["check"], 2);
    assert!(out.contains("violated: refinement `N`"), "{out}");
}

#[test]
fn a_tuple_keeps_the_label_of_a_value() {
    for (go, code) in [
        (
            "fn go(k: Secret<owner, u64>) -> (u64, u64) { (1, k) }",
            "TYPE_MISMATCH",
        ),
        (
            "fn go(k: Secret<owner, u64>) -> u64 { let t = (1, k); let (a, b) = t; b }",
            "RETURN_TYPE_MISMATCH",
        ),
        (
            "fn go(k: Tainted<str>) -> (u64, str) { (1, k) }",
            "TYPE_MISMATCH",
        ),
    ] {
        refused(&format!("{go}\nfn main() -> u64 {{ 0 }}"), code);
    }
}
