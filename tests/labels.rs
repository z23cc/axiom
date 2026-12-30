//! `Secret` and `Tainted` guard values in the checker, and change nothing when a program runs.
#[path = "support/engines.rs"]
mod engines;
mod support;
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
        "let q = P<Secret<owner, u64> | str> { v: s }; Console.print(\"x\", q.v);",
        "let x: Secret<owner, u64> | str = s; Console.print(\"x\", x);",
        "let mut v = Vec<Secret<owner, u64>>.new(); v.push(s); for x in v { Console.print(\"x\", x); }",
        "let c = |x| s; Console.print(\"x\", c(1));",
    ] {
        refused(
            &format!("fn main() -> u64 uses {{ Console }} {{ let s: Secret<owner, u64> = secret(17); {body} 1 }}"),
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
           let mut v = Vec<Secret<owner, u64>>.new(); v.push(secret(4));
           let mut t = 0; for s in v { t = t + audit declassify(s); } t
         }",
        ENGINES,
        "4",
    );
}

#[test]
fn containers_of_labelled_values_run_like_plain_ones() {
    for (ty, label) in [
        ("str", ""),
        ("Tainted<str>", "taint"),
        ("Secret<owner, str>", "secret"),
    ] {
        runs(
            &format!(
                "fn main() -> u64 {{
                   let mut v = Map<{ty}, u64>.new();
                   v.set({label}(Str.concat(\"a\", \"b\")), 7);
                   v.set({label}(\"cd\"), 9);
                   let absent = if v.has({label}(\"zz\")) {{ 1 }} else {{ 0 }};
                   v.get({label}(\"ab\")) * 100 + v.len() * 10 + absent
                 }}"
            ),
            ENGINES,
            "720",
        );
    }
    runs(
        "fn main() -> u64 uses { Task } {
           let c = Channel<Tainted<Pair>>.new(4);
           c.send(taint(Pair { v: 5, w: 6 })); c.send(taint(Pair { v: 7, w: 8 }));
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
            "fn main() -> u64 { let w = [1, 2]; let t = taint(w); let s = sanitize(t); s.len() }",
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
}

#[test]
fn a_label_does_not_hide_who_owns_a_value() {
    for (items, code) in [
        (
            "struct R { v: u64 } impl Drop for R { fn drop(self) { let _v = self.v; } }
             fn main() -> u64 { let r = R { v: 1 }; let s = taint(r); 1 }",
            "DROP_ALIAS",
        ),
        (
            "fn f(v: Vec<u64>) -> Tainted<Vec<u64>> { taint(v) } fn main() -> u64 { 1 }",
            "MVS_BORROW_ESCAPE_RETURN",
        ),
        (
            "fn main() -> u64 { let mut o = Vec.new(); arena { let v = [1]; o = taint(v); } o.len() }",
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
           let mut all = Vec<Key<Users>>.new(); all.push(k);
           let r = Ref<Users> { k: k, all: all };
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
            "fn f(k: $K) -> u64 { Str.len(sanitize(k)) } fn main() -> u64 { f(taint(\"ab\")) }",
            "2",
        ),
        (
            "fn f(s: $S) -> u64 { audit declassify(s) } fn main() -> u64 { f(secret(7)) }",
            "7",
        ),
        (
            "struct F { k: $K, s: $S }
             fn main() -> u64 { let f = F { k: taint(\"ab\"), s: secret(8) }; audit declassify(f.s) }",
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
        ("v: Map<str, $S>", "v.get(\"a\")"),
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
             fn main() -> u64 {{ P<u64> {{ v: id(4) }}.m() }}"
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
             type N = Tainted<str> where Str.len(self) > 1;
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
