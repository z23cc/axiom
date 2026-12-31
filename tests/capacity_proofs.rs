#[path = "support/engines.rs"]
mod engines;
mod support;

#[test]
fn existing_lengths_bound_capacity_and_reserve() {
    let source = r#"
        fn size(v: Vec<u64>) -> u64 ensures |r| { r == v.len() } { v.len() }
        fn copy(v: Vec<u64>, m: Map<u64, u64>, s: str, b: StrBuf) -> u64
          ensures |r| { r == b.len() }
        {
            let mut out = Vec.with_capacity(size(v));
            out.reserve(v.len());
            out.reserve(m.len());
            out.reserve(b.len());
            let mut text = StrBuf.with_capacity(s.len());
            text.push_str(s);
            b.len()
        }
        fn main() -> u64 {
            let mut m = Map<u64, u64>.new();
            m.set(1, 2);
            let mut b = StrBuf.new();
            b.push_str("abc");
            copy([1, 2], m, "hello", b)
        }"#;
    let (out, _) = support::cli(source, &["check"], 0);
    assert!(
        out.lines()
            .any(|s| s.contains(" copy#") && s.contains("Proven")),
        "{out}"
    );
    engines::agree(source, 3);

    // Wasm has no tables.
    let table = "table T { n: u64 }
        fn f() -> u64 uses { T } ensures |r| { r == T.len() } {
            let mut out = Vec.with_capacity(T.len());
            out.push(1);
            T.len()
        }
        fn main() -> u64 uses { T } { T.insert(4); f() }";
    support::cli(table, &["check"], 0);
    engines::runs(table, engines::ALL, "1");
}

#[test]
fn a_capacity_expression_can_still_exceed_the_limit() {
    for request in [
        "Vec.with_capacity(v.len() + 1152921504606846976)",
        "Tensor.zeros(4294967296, 4294967296)",
    ] {
        let source = format!(
            "fn f(v: Vec<u64>) -> u64 ensures |r| {{ r == 1 }} {{
                 let out = {request}; 1
             }}
             fn main() -> u64 {{ f([1]) }}"
        );
        let (out, _) = support::cli(&source, &["check", "--json"], 2);
        assert!(out.contains("capacity_overflow"), "{out}");
    }
}
