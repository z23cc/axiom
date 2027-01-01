use crate::support;
use support::{cli, workspace};

const DECLS: &str = "module m
trait Tr { fn m(self) -> u64; }
trait Tq { fn q(self) -> u64; }
trait Tm { fn m(self) -> u64; }
struct Box<T> { v: T }
struct S { v: u64 }";
const SHAPES: &str = "module shapes
pub struct S { pub v: u64 }
pub trait Tr { fn m(self) -> u64; }
impl S { pub fn a(self) -> u64 { 1 } }
impl Tr for S { fn m(self) -> u64 { 1 } }";

#[test]
fn distinct_impls_keep_all_their_methods() {
    for (items, value) in [
        ("impl<T> Box<T> { fn a(self) -> u64 { 1 } } impl<T> Box<T> { fn b(self) -> u64 { 2 } }
          fn main() -> u64 { let a = new Box<u64> { v: 1 }; a.a() * 10 + a.b() }", 12),
        (r#"impl Tr for Box<str> { fn m(self) -> u64 { 1 } } impl Tr for Box<u64> { fn m(self) -> u64 { 2 } }
          fn main() -> u64 { let a = new Box<u64> { v: 1 }; let b = new Box<str> { v: "x" }; a.m() * 10 + b.m() }"#, 21),
        ("impl S { fn a(self) -> u64 { 1 } } impl S { fn b(self) -> u64 { 2 } }
          fn main() -> u64 { let a = new S { v: 1 }; a.a() * 10 + a.b() }", 12),
        ("impl<T> Box<T> { fn a(self) -> u64 { 1 } } impl<U> Tr for Box<U> { fn m(self) -> u64 { 2 } } impl<U> Tq for Box<U> { fn q(self) -> u64 { 3 } }
          fn main() -> u64 { let a = new Box<u64> { v: 1 }; a.a() * 100 + a.m()*10 + a.q() }", 123),
        ("impl<T> Box<Vec<T>> { fn a(self) -> u64 { 1 } } impl<T> Box<T> { fn b(self) -> u64 { 2 } }
          fn main() -> u64 { let a = new Box<u64> { v: 1 }; a.b() }", 2),
    ] {
        let (out, _) = cli(&format!("{DECLS}\n{items}"), &["run"], 0);
        assert!(
            out.trim_end().ends_with(&format!("=> {value}")),
            "{items}\n{out}"
        );
    }
    let source = "module main
        import shapes;
        impl S { fn b(self) -> u64 { 2 } }
        fn main() -> u64 { let s = new S { v: 1 }; s.a() * 10 + s.b() }";
    let (out, _) = workspace(source, &[("shapes.ax", SHAPES)], &["run"], 0);
    assert!(out.trim_end().ends_with("=> 12"), "{out}");
}

#[test]
fn every_impl_of_a_type_is_part_of_its_semantic_node() {
    let node = |a: u64, b: u64| {
        let source = format!(
            "{DECLS}\nimpl S {{ fn a(self) -> u64 {{ {a} }} }}\nimpl Tr for S {{ fn m(self) -> u64 {{ {b} }} }}"
        );
        let graph =
            axiom::csg::SemanticGraph::build(&axiom::parser::parse_module(&source).unwrap());
        graph.nodes["impl::S"].hash.clone()
    };
    assert_eq!(node(1, 2), node(1, 2));
    assert_ne!(node(1, 2), node(3, 2));
    assert_ne!(node(1, 2), node(1, 3));
}

#[test]
fn the_check_of_a_method_has_the_hash_of_the_impls_of_its_type() {
    let source = format!(
        "{DECLS}\nimpl S {{ fn a(self) -> u64 {{ 1 }} }}\nimpl Tr for S {{ fn m(self) -> u64 {{ 2 }} }}"
    );
    let (out, _) = cli(&source, &["check", "--json"], 0);
    let report: serde_json::Value = serde_json::from_str(&out).unwrap();
    let symbols = report["symbols"].as_array().unwrap();
    let impls = symbols.iter().find(|s| s["name"] == "impl::S").unwrap();
    let hash = impls["hash"].as_str().unwrap();
    let checks = report["tier1_verifications"].as_array().unwrap();
    for method in ["a", "m"] {
        let symbol = format!("m.S.{method}{hash}");
        assert!(checks.iter().any(|c| c["symbol"] == symbol), "{out}");
    }
}

#[test]
fn overlapping_impls_and_duplicate_methods_are_rejected() {
    for (items, code) in [
        (r#"impl<T> Tr for Box<T> { fn m(self) -> u64 { 1 } } impl Tr for Box<u64> { fn m(self) -> u64 { 2 } }
          fn main() -> u64 { let a = new Box<u64> { v: 1 }; let b = new Box<str> { v: "x" }; a.m() * 10 + b.m() }"#, "DUPLICATE_IMPL"),
        ("impl Tr for S { fn m(self) -> u64 { 1 } } impl Tr for S { fn m(self) -> u64 { 2 } }
          fn main() -> u64 { let a = new S { v: 1 }; a.m() }", "DUPLICATE_IMPL"),
        ("impl<T> Tr for Box<Vec<T>> { fn m(self) -> u64 { 1 } } impl<T> Tr for Box<T> { fn m(self) -> u64 { 2 } }
          fn main() -> u64 { let a = new Box<u64> { v: 1 }; let b = new Box<Vec<str>> { v: [] }; a.m() *10 + b.m() }", "DUPLICATE_IMPL"),
        ("impl Tr for S { fn m(self) -> u64 { 1 } } impl Tm for S { fn m(self) -> u64 { 2 } }
          fn main() -> u64 { let a = new S { v: 1 }; a.m() }", "DUPLICATE_METHOD"),
        ("impl S { fn a(self) -> u64 { 1 } } impl S { fn a(self) -> u64 { 2 } }
          fn main() -> u64 { let a = new S { v: 1 }; a.a() }", "DUPLICATE_METHOD"),
        ("impl S { fn a(self) -> u64 { 1 } fn a(self) -> u64 { 2 } }
          fn main() -> u64 { let a = new S { v: 1 }; a.a() }", "DUPLICATE_METHOD"),
        (r#"impl Box<u64> { fn a(self) -> u64 { 1 } } impl Box<str> { fn a(self) -> u64 { 2 } } impl<T> Box<T> { fn a(self) -> u64 { 3 } }
          fn main() -> u64 { let a = new Box<u64> { v: 1 }; let b = new Box<str> { v: "x" }; let c = new Box<bool> { v: true }; a.a() * 100 + b.a()*10 + c.a() }"#, "DUPLICATE_METHOD"),
        ("type Id = u64;
          impl Box<Id> { fn a(self) -> u64 { 1 } } impl Box<u64> { fn a(self) -> u64 { 2 } }
          fn main() -> u64 { let a = new Box<u64> { v: 1 }; a.a() }", "DUPLICATE_METHOD"),
        ("impl Drop for S { fn drop(self) {} } impl Drop for S { fn drop(self) {} }
          fn main() -> u64 { 1 }", "INVALID_DROP_IMPL"),
    ] {
        let (out, _) = cli(&format!("{DECLS}\n{items}"), &["check"], 2);
        assert!(out.contains(&format!("[{code}]")), "{items}\n{out}");
    }
    let source = "module main2
        import shapes;
        impl S { fn a(self) -> u64 { 2 } }
        impl Tr for S { fn m(self) -> u64 { 1 } }
        fn main() -> u64 { let s = new S { v: 1 }; s.a() * 10 }";
    let (out, _) = workspace(source, &[("shapes.ax", SHAPES)], &["check"], 2);
    assert!(
        out.contains("[DUPLICATE_METHOD]") && out.contains("[DUPLICATE_IMPL]"),
        "{out}"
    );
}

#[test]
fn an_impl_that_clashes_with_the_library_is_reported_where_the_program_has_it() {
    for (source, code) in [
        (
            "module m
             impl Drop for JsonDoc { fn drop(self) {} }
             fn main() -> u64 { let d = Json.parse(\"{}\"); 1 }",
            "INVALID_DROP_IMPL",
        ),
        (
            "module m
             impl Bytes { fn len(self) -> u64 { 77 } }
             fn main() -> u64 { let b = Bytes.from_str(\"abc\"); b.len() }",
            "DUPLICATE_METHOD",
        ),
    ] {
        let (out, _) = cli(source, &["check"], 2);
        let line = out.lines().find(|line| line.contains(code)).unwrap_or("");
        assert!(line.contains("2:"), "{source}\n{out}");
    }
}
