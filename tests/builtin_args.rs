use crate::engines;

use engines::{ENGINES, refused, runs};

fn rejects(items: &str, code: &str, symbol: &str, message: &str) -> String {
    let source = format!("module demo\n{items}");
    let out = refused(&source, code);
    let mut errors = out.lines().filter(|line| line.contains("✗ ["));
    let error = errors.next().unwrap();
    assert!(
        error.contains(&format!("[{code}]"))
            && error.contains(&format!(": {symbol} —"))
            && error.contains(message)
            && errors.next().is_none(),
        "{source}\n{out}"
    );
    out
}

#[test]
fn vector_indices_bounds_and_capacity_require_unsigned_integers() {
    for ty in ["i64", "f64", "str"] {
        for (expr, method) in [
            ("v.get(i)", "get"),
            ("v[i]", "get"),
            ("v[i] = 1", "get"),
            ("v.set(i, 1)", "set"),
            ("v.slice(i, 2)", "slice"),
            ("v.slice(0, i)", "slice"),
            ("Vec.with_capacity(i)", "with_capacity"),
        ] {
            let items = format!("fn f(mut v: Vec<u64>, i: {ty}) {{ {expr}; }}");
            let message = format!("`{method}` of Vec takes u64 here, found {ty}");
            rejects(&items, "TYPE_MISMATCH", "f", &message);
        }
    }
}

#[test]
fn builtins_report_the_expected_and_actual_argument_types() {
    for (items, message) in [
        (
            "fn f() { Str.len(5); }",
            "`len` of Str takes str here, found u64",
        ),
        (
            "fn f(s: str) { Str.slice(s, -1, 2); }",
            "`slice` of Str takes u64 here, found i64",
        ),
        (
            r#"fn f(mut m: Map<str, u64>) { m.reserve("a"); }"#,
            "`reserve` of Map takes u64 here, found str",
        ),
        (
            "fn f(mut b: StrBuf) { b.push_str(1); }",
            "`push_str` of StrBuf takes str here, found u64",
        ),
    ] {
        rejects(items, "TYPE_MISMATCH", "f", message);
    }
}

#[test]
fn suggestions_distinguish_float_literals_secrets_and_tainted_values() {
    for (items, message, hint) in [
        (
            "fn f(mut t: Tensor) { t.set(0, 0, 5); }",
            "`set` of Tensor takes f64 here, found u64",
            "write `5.0`",
        ),
        (
            "fn f(v: Vec<u64>, i: Secret<owner, u64>) { v.get(i); }",
            "`get` of Vec takes u64 here, found Secret<owner, u64>",
            "declassify",
        ),
        (
            "fn f(v: Vec<u64>, i: Tainted<u64>) { v.get(i); }",
            "`get` of Vec takes u64 here, found Tainted<u64>",
            "sanitize",
        ),
    ] {
        let out = rejects(items, "TYPE_MISMATCH", "f", message);
        assert!(
            out.lines()
                .any(|line| line.contains("hint:") && line.contains(hint)),
            "{items}\n{out}"
        );
    }
}

#[test]
fn builtins_accept_literals_conversions_and_inferred_text() {
    for (body, value) in [
        (r#"let s = taint("abc"); sanitize(Str.len(s))"#, "3"),
        (r#"sanitize(Str.len(Str.slice(taint("abcd"), 1, 3)))"#, "2"),
        (r#"let f = |s| Str.len(s); f("ab")"#, "2"),
        (
            "let mut v = Vec.with_capacity(2); v.push(4); v.set(0, 5); let w = v.slice(0, 1); v[0] + w.get(0)",
            "10",
        ),
        (
            "let i: i64 = 1; let v = [5, 6]; v[U64.from_bits(i)] + v.get(U64.from_bits(i))",
            "12",
        ),
        (
            r#"let mut m = Map<str, u64>.new(); m.reserve(3); m.set("a", 4); m.get("a")"#,
            "4",
        ),
        (
            "let mut t = Tensor.zeros(1, 1); t.set(0, 0, 5.0); if t.get(0, 0) == 5.0 { 1 } else { 0 }",
            "1",
        ),
    ] {
        runs(
            &format!("module demo\nfn main() -> u64 {{ {body} }}"),
            ENGINES,
            value,
        );
    }
}

#[test]
fn a_template_must_supply_the_concrete_type_a_builtin_requires() {
    for (items, symbol, message) in [
        (
            "fn at<T>(v: Vec<u64>, i: T) -> u64 { v.get(i) }",
            "at",
            "`get` of Vec takes u64 here, found T",
        ),
        (
            "fn n<T>(s: T) -> u64 { Str.len(s) }",
            "n",
            "`len` of Str takes str here, found T",
        ),
    ] {
        rejects(items, "TYPE_MISMATCH", symbol, message);
    }
}

const FIRST: &str = "fn first<T>(v: Vec<T>) -> T { v[0] }";
const LENGTH: &str = "fn n<T>(v: Vec<T>) -> u64 { v.len() }";
const PUT: &str = "fn put<K, V>(mut m: Map<K, V>, k: K, v: V) { m.set(k, v); }";
const MAKE: &str = "fn mk<T>(f: fn(u64) -> T) -> T { f(3) }";
const SAME: &str = "fn same<T>(f: fn(T) -> T, x: T) -> T { f(x) }";

#[test]
fn generic_calls_infer_container_arguments_and_results() {
    let all = "fn all<T>(x: T) -> Vec<T> { let mut v = Vec<T>.new(); v.push(x); v }
        fn n(s: str) -> u64 { Str.len(s) }";
    let recursive = "fn go<T>(v: Vec<T>, n: u64) -> u64 {
        if n == 0 { v.len() } else { go(v, n - 1) }
    }";
    for (items, body, value) in [
        (FIRST, r#"Str.len(first(["abc"]))"#, "3"),
        (all, r#"let s = all("abc"); n(s[0])"#, "3"),
        (
            PUT,
            r#"let mut m = Map<str, u64>.new(); put(mut m, "a", 4); m.get("a")"#,
            "4",
        ),
        (LENGTH, "n([])", "0"),
        (LENGTH, "n(Vec<str>.new())", "0"),
        (recursive, r#"go(["a"], 3)"#, "1"),
    ] {
        let source = format!("module demo\n{items}\nfn main() -> u64 {{ {body} }}");
        runs(&source, ENGINES, value);
    }
}

#[test]
fn generic_calls_infer_types_from_callbacks_and_later_arguments() {
    let fold = "fn go<A, B>(v: Vec<A>, take init: B, f: fn(B, A) -> B) -> B {
        let mut a = init; for x in v { a = f(a, x); } a
    }";
    let named = format!("{SAME} fn inc(x: u64) -> u64 {{ x + 1 }}");
    for (items, body, value) in [
        (MAKE, "mk(|x| x + 1)", "4"),
        (MAKE, r#"Str.len(mk(|x| f"ab{x}"))"#, "3"),
        (SAME, "same(|x| x + 1, 4)", "5"),
        (SAME, r#"Str.len(same(|s| Str.slice(s, 0, 2), "abc"))"#, "2"),
        (&named, "same(inc, 3)", "4"),
        (
            fold,
            r#"go(["a", "bc"], take 0, |a, s| a + Str.len(s))"#,
            "3",
        ),
    ] {
        let source = format!("module demo\n{items}\nfn main() -> u64 {{ {body} }}");
        runs(&source, ENGINES, value);
    }
}

#[test]
fn generic_arguments_and_callback_results_must_agree() {
    for (items, body, message) in [
        (
            FIRST,
            "Str.len(first([1]))",
            "`len` of Str takes str here, found u64",
        ),
        (
            PUT,
            r#"let mut m = Map<str, u64>.new(); put(mut m, 7, 4); m.len()"#,
            "argument for 'k' expects str, found u64",
        ),
        (
            "fn pick<T>(a: T, b: T) -> T { a }",
            r#"pick(1, "a")"#,
            "argument for 'b' expects u64, found str",
        ),
        (
            "fn same<T>(x: T, f: fn(T) -> u64) -> u64 { f(x) }",
            "same(5, |x| Str.len(x))",
            "`len` of Str takes str here, found u64",
        ),
        (
            "fn same<T>(f: fn(T) -> u64, x: T) -> u64 { f(x) }",
            r#"same(|x| "no", "ab")"#,
            "must return u64, found str",
        ),
    ] {
        let source = format!("{items}\nfn main() -> u64 {{ {body} }}");
        rejects(&source, "TYPE_MISMATCH", "main", message);
    }
}

#[test]
fn a_later_argument_constrains_the_body_and_result_of_an_earlier_closure() {
    for (call, message) in [
        (
            "same(|x| Str.len(x), 5)",
            "`len` of Str takes str here, found u64",
        ),
        (r#"same(|x| "no", 5)"#, "found str"),
    ] {
        let items = format!("{SAME}\nfn main() -> u64 {{ {call} }}");
        rejects(&items, "TYPE_MISMATCH", "main", message);
    }
}

#[test]
fn a_contract_cannot_forward_an_effectful_function_parameter() {
    let items = "fn apply(x: u64, g: fn(u64) -> u64) -> u64 { g(x) }
        fn f(x: u64, step: fn(u64) -> u64 uses { Fs }) -> u64 uses { Fs }
            requires { apply(x, step) == x } { x }";
    rejects(
        items,
        "CONTRACT_EFFECT",
        "f",
        "function 'step', which uses `Fs`",
    );
}
