//! `[]` takes its type from the place that it gets into.

use crate::engines;

const ITEMS: &str = r#"
struct P { x: u64 }
struct L { a: Vec<u64>, b: Vec<str>, d: Vec<i64>, e: Vec<u8>, f: Vec<Vec<u64>> }
struct Box<Q> { v: Vec<Q> }
enum E { A { v: Vec<str> }, B }
type Ids = Vec<P>;
impl L { fn add(self, x: Vec<P>) -> u64 { x.len() } fn none() -> Vec<str> { [] } }
fn points(v: Vec<P>) -> u64 { v.len() }
fn names(v: Vec<str>) -> u64 { v.len() }
fn no_points() -> Ids { [] }
fn some(c: bool) -> Vec<str> { if c { return []; } let mut v: Vec<str> = []; v.push("ab"); v }
fn of<Q>(a: Q) -> Vec<Q> { let mut v: Vec<Q> = []; v.push(a); v }
fn maybe(c: bool) -> Option<Vec<str>> { if c { Some([]) } else { None } }
fn line() -> L { new L { a: [], b: [], d: [], e: [], f: [[], [1]] } }
"#;

#[test]
fn an_empty_list_has_the_type_of_its_place() {
    engines::agree_all(
        ITEMS,
        "",
        &[
            (
                "points([]) + names([]) + no_points().len() + some(true).len()",
                0,
            ),
            (
                "some(false)[0].len() * 10 + of(\"abc\")[0].len() + of(new P { x: 4 })[0].x",
                27,
            ),
            (
                "let mut l = line(); l.b.push(\"xyz\"); l.d.push(-1); l.e.push(l.b.len() + 299); if l.d[0] < 0 { l.b[0].len() * 100 + l.e[0] } else { 0 }",
                344,
            ),
            ("line().add([]) + L.none().len() + line().f.len()", 2),
            (
                "let mut v: Vec<P> = []; v.push(new P { x: 3 }); let x = v[0].x; v = []; x * 10 + v.len()",
                30,
            ),
            (
                "let mut v: Vec<Vec<str>> = [[]]; v.push([]); v[1] = []; v.len()",
                2,
            ),
            ("match maybe(true) { Some(v) => v.len(), None => 9 }", 0),
            (
                "let e = new E.A { v: [] }; match e { E.A as a => a.v.len(), E.B => 9 }",
                0,
            ),
            (
                "let t: (Vec<u8>, Vec<str>) = ([], []); t.0.len() + t.1.len()",
                0,
            ),
            ("points(if 1 < 2 { [] } else { no_points() })", 0),
            ("names(match 1 { 1 => [], _ => some(false) })", 0),
            ("let b = new Box<str> { v: [] }; b.v.len()", 0),
        ],
    );
    let literal =
        format!("module m\n{ITEMS}\nfn main() -> u64 {{ let mut l = line(); l.e.push(300); 0 }}");
    let words = "integer literal 300 is out of range for u8";
    engines::no_check(&literal, "TYPE_MISMATCH", words);
}

#[test]
fn an_empty_list_without_a_type_holds_u64() {
    engines::agree(
        "module m fn main() -> u64 { let mut v = []; v.push(3); v[0] }",
        3,
    );
    engines::no_check(
        "module m fn main() -> u64 { let mut v = []; v.push(\"a\"); v.len() }",
        "TYPE_MISMATCH",
        "holds u64, found str",
    );
}
