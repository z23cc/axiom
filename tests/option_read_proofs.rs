//! What a proof knows about `v.get(i)`, `v.pop()`, `m.get(k)` and `m[k]`.

/// The status of `f` in `items`, and the whole result.
fn status(items: &str) -> (String, String) {
    let source = format!("module m\n{items}\n");
    let report = axiom::acp::analyze_source(&source).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{source}\n{:?}",
        report.tier0.diagnostics
    );
    let proof = report.tier1.iter().find(|p| p.fn_name == "f").unwrap();
    (proof.status.as_str().into(), format!("{proof:?}"))
}

pub(crate) fn proven(items: &str) {
    let (status, proof) = status(items);
    assert_eq!(status, "PROVEN", "{items}\n{proof}");
}

pub(crate) fn not_proven(items: &str) {
    let (status, proof) = status(items);
    assert_ne!(status, "PROVEN", "{items}\n{proof}");
}

#[test]
fn get_of_a_list_is_some_exactly_inside_it() {
    let f = "fn f(v: Vec<u64>, i: u64)";
    proven(&format!(
        "{f} -> u64 ensures |r| {{ if i < v.len() {{ r == v[i] }} else {{ r == 5 }} }} {{ v.get(i).unwrap_or(5) }}"
    ));
    not_proven(&format!(
        "{f} -> u64 ensures |r| {{ r != 5 || i < v.len() }} {{ v.get(i).unwrap_or(5) }}"
    ));
    proven(&format!(
        "{f} -> bool ensures |r| {{ r == (i < v.len()) }} {{ v.get(i).is_some() }}"
    ));
    not_proven(&format!(
        "{f} -> bool ensures |r| {{ r == (i <= v.len()) }} {{ v.get(i).is_some() }}"
    ));
}

#[test]
fn pop_removes_the_last_element_of_a_list_that_has_one() {
    let f = "fn f(mut v: Vec<u64>)";
    proven(&format!(
        "{f} -> u64 requires {{ v.len() > 0 }}
         ensures |r| {{ r == old(v[v.len() - 1]) && v.len() == old(v.len()) - 1 }} {{ v.pop().unwrap_or(7) }}"
    ));
    proven(&format!(
        "{f} -> u64 requires {{ v.len() == 0 }} ensures |r| {{ r == 7 && v.len() == 0 }} {{ v.pop().unwrap_or(7) }}"
    ));
    not_proven(&format!(
        "{f} -> u64 requires {{ v.len() == 0 }} ensures |r| {{ r == 0 }} {{ v.pop().unwrap_or(7) }}"
    ));
    not_proven(&format!(
        "{f} -> u64 ensures |r| {{ v.len() == old(v.len()) - 1 }} {{ v.pop(); 0 }}"
    ));
    not_proven(&format!(
        "{f} -> u64 requires {{ v.len() > 0 }} ensures |r| {{ v.len() == old(v.len()) }} {{ v.pop(); 0 }}"
    ));
}

#[test]
fn get_of_a_map_is_some_exactly_for_its_keys() {
    let f = "fn f(m: Map<u64, u64>, k: u64) -> u64";
    proven(&format!(
        "{f} ensures |r| {{ m.has(k) || r == 5 }} {{ m.get(k).unwrap_or(5) }}"
    ));
    proven(&format!(
        "{f} requires {{ m.has(k) }} ensures |r| {{ r == m[k] }} {{ m.get(k).unwrap_or(5) }}"
    ));
    not_proven(&format!(
        "{f} ensures |r| {{ m.has(k) || r == 0 }} {{ m.get(k).unwrap_or(5) }}"
    ));
}

#[test]
fn a_read_of_a_map_has_to_have_its_key() {
    let f = "fn f(mut m: Map<u64, u64>, k: u64) -> u64";
    proven(&format!(
        "{f} requires {{ m.has(k) && m[k] > 1 }} ensures |r| {{ r > 1 }} {{ m[k] }}"
    ));
    proven(&format!(
        "{f} ensures |r| {{ if m.has(k) {{ r == m[k] }} else {{ r == 0 }} }} {{ m.get_or(k, 0) }}"
    ));
    for (contract, body) in [
        ("ensures |r| { r >= 0 }", "m[k]"),
        ("ensures |r| { r == m[k] }", "m.get_or(k, 0)"),
        (
            "ensures |r| { r == 0 }",
            "let n = Map<u64, u64>.new(); n[k]",
        ),
        ("ensures |r| { r == 0 }", "m[k] = 1; m.remove(k); m[k]"),
    ] {
        not_proven(&format!("{f} {contract} {{ {body} }}"));
    }
    for ty in ["f64", "bool"] {
        not_proven(&format!(
            "fn f(m: Map<str, {ty}>) -> {ty} ensures |r| {{ true }} {{ m[\"a\"] }}"
        ));
    }
    not_proven("fn f(m: Map<str, str>) -> u64 ensures |r| { r >= 0 } { m[\"a\"].len() }");
}

#[test]
fn a_compound_assignment_of_a_map_has_to_have_its_key() {
    let f = "fn f(mut m: Map<u64, u64>, k: u64) -> u64";
    proven(&format!(
        "{f} ensures |r| {{ r == 5 }} {{ m[k] = 2; m[k] += 3; m[k] }}"
    ));
    not_proven(&format!(
        "{f} ensures |r| {{ r == 3 }} {{ m.clear(); m[k] += 3; m[k] }}"
    ));
    for op in [
        "+%=", "-%=", "*%=", "|=", "&=", "^=", "<<=", ">>=", "/=", "%=",
    ] {
        not_proven(&format!(
            "{f} ensures |r| {{ r == 0 }} {{ m[k] {op} 3; 0 }}"
        ));
        proven(&format!(
            "{f} requires {{ m.has(k) }} ensures |r| {{ r == 0 }} {{ m[k] {op} 3; 0 }}"
        ));
    }
}

#[test]
fn a_loop_that_removes_a_key_loses_it() {
    not_proven(
        "fn f(mut m: Map<u64, u64>, n: u64) -> u64 requires { n < 100 } ensures |r| { r == 0 } {
    m[0] = 0;
    let mut i: u64 = 0;
    while i < n invariant { i <= n, m[0] == 0 } { m.remove(0); i += 1; }
    0
}",
    );
}

#[test]
fn get_in_a_generic_impl_says_when_it_is_some() {
    let items = "struct S<T> { v: Vec<T> }
impl<T> S<T> { fn n(self, i: u64) -> Option<T> { self.v.get(i) } }";
    let f = "fn f(s: S<u64>, i: u64) -> bool";
    let body = "{ s.n(i).is_some() }";
    proven(&format!(
        "{items}\n{f} ensures |r| {{ r == (i < s.v.len()) }} {body}"
    ));
    not_proven(&format!("{items}\n{f} ensures |r| {{ r }} {body}"));
}
