//! `get` and `pop` of a list and `get` of a map give an `Option`, and `m[k]` needs its key.
use crate::{engines, support};

const ITEMS: &str = "struct P { a: u64, b: f64 }
struct H { v: Vec<u64>, m: Map<u64, u64> }
enum E { X { n: u64 }, Y }
fn value(e: Option<E>) -> u64 { match e { Some(x) => match x { E.X as q => q.n, E.Y => 1 }, None => 3 } }
struct Stack<T> { items: Vec<T> }
impl<T> Stack<T> {
    fn pop(mut self) -> Option<T> { self.items.pop() }
    fn get(self, i: u64) -> Option<T> { self.items.get(i) }
}
struct Q { n: u64 }
impl Q {
    fn get(self, i: u64) -> u64 { self.n + i }
    fn pop(mut self) -> u64 { self.n -= 1; self.n }
}
type Row = Vec<u64>;
fn first<T>(v: Vec<T>, d: T) -> T { v.get(0).unwrap_or(d) }
fn next(r: Row, i: u64) -> Option<u64> { let x = r.get(i)?; Some(x + 1) }
";

#[test]
fn a_read_outside_a_list_or_of_a_missing_key_gives_none() {
    engines::agree_all(
        ITEMS,
        "",
        &[
            ("let v = [4, 5]; v.get(1).unwrap_or(9)", 5),
            ("let v = [4, 5]; v.get(2).unwrap_or(9)", 9),
            (
                "let v = [4, 5]; if v.get(18446744073709551615).is_none() { 1 } else { 2 }",
                1,
            ),
            (
                "let v = [1.5]; if v.get(0).unwrap_or(0.0) == 1.5 && v.get(1).is_none() { 1 } else { 2 }",
                1,
            ),
            (
                "let v = [\"ab\"]; v.get(0).unwrap_or(\"\").len() * 10 + v.get(1).unwrap_or(\"abc\").len()",
                23,
            ),
            (
                "let v = [new P { a: 3, b: 1.0 }]; v.get(0).unwrap_or(new P { a: 9, b: 0.0 }).a",
                3,
            ),
            (
                "let v = [E.Y, new E.X { n: 7 }]; value(v.get(0)) * 100 + value(v.get(1)) * 10 + value(v.get(2))",
                173,
            ),
            (
                "let r = [[1, 2], [3]]; r[1].get(0).unwrap_or(9) * 10 + r[1].get(1).unwrap_or(9)",
                39,
            ),
            (
                "let mut m = Map<str, u64>.new(); m[\"a\"] = 7; m.get(\"a\").unwrap_or(1) * 10 + m.get(\"b\").unwrap_or(2)",
                72,
            ),
            (
                "let mut m = Map<u64, f64>.new(); m[1] = 2.5; if m.get(1).unwrap_or(0.0) == 2.5 && m.get(2).is_none() { 1 } else { 2 }",
                1,
            ),
            (
                "let mut h = new H { v: [8], m: Map<u64, u64>.new() }; h.m[1] = 4; h.v.get(0).unwrap_or(0) + h.m.get(1).unwrap_or(0) + h.m.get(2).unwrap_or(100)",
                112,
            ),
            ("let v = [6]; first(v, 1) * 10 + first([], 2)", 62),
            (
                "let v: Row = [3]; next(v, 0).unwrap_or(0) * 10 + next(v, 1).unwrap_or(7)",
                47,
            ),
        ],
    );
}

#[test]
fn pop_gives_the_last_element_and_none_for_an_empty_list() {
    engines::agree_all(
        ITEMS,
        "",
        &[
            (
                "let mut v = [4, 5]; let a = v.pop(); let b = v.pop(); let c = v.pop(); v.pop();
                 if c.is_some() { return 1; } a.unwrap_or(0) * 100 + b.unwrap_or(0) * 10 + v.len()",
                540,
            ),
            (
                "let mut v = [1.5, 2.5]; if v.pop().unwrap_or(0.0) != 2.5 { return 2; } v.len()",
                1,
            ),
            (
                "let mut v = [\"ab\", \"c\"]; v.pop().unwrap_or(\"\").len() * 10 + v.len()",
                11,
            ),
            (
                "let mut v = [-3]; if v.pop().unwrap_or(0) != -3 { return 2; } v.len()",
                0,
            ),
            (
                "let mut v = [new P { a: 3, b: 1.0 }]; let q = v.pop().unwrap_or(new P { a: 0, b: 0.0 });
                 if v.pop().is_some() || q.b != 1.0 { return 2; } q.a",
                3,
            ),
            (
                "let mut v = [E.Y, new E.X { n: 7 }]; let a = value(v.pop()); let b = value(v.pop());
                 a * 100 + b * 10 + value(v.pop())",
                713,
            ),
            (
                "let mut v: Vec<(u64, u64)> = [(1, 2)]; let a = v.pop().unwrap_or((8, 9));
                 let b = v.pop().unwrap_or((8, 9)); a.0 * 100 + a.1 * 10 + b.0",
                128,
            ),
            (
                "let mut v: Vec<Option<u64>> = [None, Some(3)]; let a = v.pop(); let b = v.pop();
                 if a.is_none() || b.is_none() { return 1; } if v.pop().is_some() { return 2; } 7",
                7,
            ),
            (
                "let mut h = new H { v: [8], m: Map<u64, u64>.new() }; h.v.pop().unwrap_or(0) * 10 + h.v.len()",
                80,
            ),
            (
                "let mut r = [[1, 2], [3, 4]]; r[1].pop().unwrap_or(0) * 10 + r[1].len()",
                41,
            ),
            (
                "let mut s = new Stack<u64> { items: [3, 4] }; s.pop().unwrap_or(0) * 10 + s.get(0).unwrap_or(9)",
                43,
            ),
        ],
    );
}

#[test]
fn pop_of_a_list_of_bytes_gives_an_option_outside_wasm() {
    let source = "module m
fn main() -> u64 {
    let mut v: Vec<u8> = [];
    v.push(200);
    v.pop().unwrap_or(0) + v.pop().unwrap_or(1)
}";
    engines::runs(source, engines::ALL, "201");
}

#[test]
fn methods_of_a_program_named_get_and_pop_are_its_own() {
    engines::agree_all(
        ITEMS,
        "",
        &[("let mut q = new Q { n: 5 }; q.pop() * 10 + q.get(2)", 46)],
    );
}

#[test]
fn a_compound_assignment_changes_the_value_of_a_key() {
    engines::agree_all(
        ITEMS,
        "",
        &[
            (
                "let mut m = Map<u64, u64>.new(); m[1] = 12; m[1] += 3; m[1] -= 1; m[1] *= 2; m[1] /= 4;
                 m[1] |= 8; m[1] <<= 1; m[1]",
                30,
            ),
            (
                "let mut h = new H { v: [], m: Map<u64, u64>.new() }; h.m[1] = 4; h.m[1] += 2; h.m[1]",
                6,
            ),
        ],
    );
}

#[test]
fn a_missing_key_stops_the_program_on_every_engine() {
    for (ty, value) in [
        ("u64", "7"),
        ("i64", "-7"),
        ("f64", "1.5"),
        ("bool", "true"),
        ("str", "\"x\""),
    ] {
        let read = format!(
            "module m
fn main() -> u64 {{
    let mut m = Map<u64, {ty}>.new();
    m[1] = {value};
    let a = m[1];
    let b = m[2];
    m.len()
}}"
        );
        stops(&read);
    }
    for op in [
        "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "+%=", "-%=", "*%=",
    ] {
        stops(&format!(
            "module m
fn main() -> u64 {{ let mut m = Map<str, u64>.new(); m[\"a\"] = 1; m[\"b\"] {op} 1; 2 }}"
        ));
    }
}

fn stops(source: &str) {
    for (nth, args) in engines::ALL.iter().enumerate() {
        let exit = if nth < engines::ENGINES.len() { 1 } else { 102 };
        let (_, err) = support::cli(source, args, exit);
        assert!(err.contains("not in the map"), "{args:?}: {source}\n{err}");
    }
    engines::traps(source);
}

#[test]
fn a_read_that_has_no_option_is_refused() {
    for body in [
        "let rows = [[1]]; let a = rows.get(0); 1",
        "let mut rows = [[1]]; let a = rows.pop(); 1",
        "let m = Map<u64, Vec<u64>>.new(); let a = m.get(1); 1",
    ] {
        let source = format!("module m\nfn main() -> u64 {{ {body} }}");
        engines::refused(&source, "OPTION_OF_OWNED");
    }
    for change in ["v.pop();", "v.push(1);"] {
        let source = format!("module m\nfn f(v: Vec<u64>) {{ {change} }}");
        engines::refused(&source, "IMMUTABLE_MUTATION");
    }
    let own = "module m
enum Option<T> { Some { value: T }, None }
fn main() -> u64 { let v = [1]; v.get(0); 1 }";
    support::cli(own, &["check"], 2);
}

#[test]
fn a_small_function_on_an_enum_does_the_same_inside_its_caller() {
    let items = "struct P { a: u64, b: f64 }
enum E { N { n: u64 }, F { f: f64, s: str }, C }
fn at(v: Vec<u64>, want: u64) -> Option<u64> {
    let mut i = 0;
    while true {
        if i == v.len() { break; }
        if v[i] == want { return Some(i); }
        i += 1;
    }
    None
}
fn part(n: u64) -> Option<str> { if n > 2 { return None; } if n == 1 { Some(\"ab\") } else { Some(\"c\") } }
fn half(n: u64) -> Option<f64> { if n % 2 == 1 { None } else { Some(2.25) } }
fn pair(n: u64) -> Option<P> { if n == 0 { None } else { Some(new P { a: n, b: 1.5 }) } }
fn sort(n: u64) -> E { if n == 0 { return E.C; } if n == 1 { new E.N { n: 40 } } else { new E.F { f: 2.5, s: \"xyz\" } } }
fn size(e: E) -> u64 { match e { E.N as x => x.n, E.F as x => x.s.len() + (if x.f > 2.0 { 100 } else { 0 }), E.C => 7 } }
fn less(mut left: u64, n: u64) -> Option<u64> { if left < n { return None; } left -= n; Some(left) }
fn down(n: u64) -> Option<u64> { if n == 0 { None } else if n == 1 { Some(5) } else { down(n - 1) } }
fn check(n: u64) -> Result<u64, str> { if n > 3 { Err(\"large\") } else { Ok(n) } }
fn twice(n: u64) -> Result<u64, str> { let x = check(n)?; let y = check(x + 1)?; Ok(x * 10 + y) }
fn text(n: u64) -> Option<u64> { arena { let mut b = StrBuf.new(); b.push_u64(n); if b.len() > 1 { return None; } } Some(n) }
";
    engines::agree_all(
        items,
        "",
        &[
            (
                "let v = [4, 5, 6]; let mut t = 0; for i in 3..8 { t = t * 10 + at(v, i).unwrap_or(9); } t",
                90129,
            ),
            (
                "let mut t = 0; for i in 0..5 { t = t * 10 + match part(i) { Some(s) => s.len(), None => 5 }; } t",
                12155,
            ),
            (
                "let mut t = 0.0; for i in 0..7 { t += half(i).unwrap_or(0.25); } if t == 9.75 { 675 } else { 1 }",
                675,
            ),
            (
                "let mut t = 0; for i in 0..3 { let p = pair(i).unwrap_or(new P { a: 8, b: 0.5 }); t = t * 10 + p.a; if p.b > 1.0 { t += 1; } } t",
                823,
            ),
            (
                "size(sort(0)) * 10000 + size(sort(1)) * 1000 + size(sort(2))",
                110103,
            ),
            (
                "let mut e = sort(0); let mut t = 0; for i in 0..3 { t = t * 1000 + size(e); e = sort(i + 1); } t",
                7040103,
            ),
            (
                "let mut left = 9; let mut n = 0; while less(mut left, 4).is_some() { n += 1; } n * 10 + left",
                21,
            ),
            ("down(6).unwrap_or(1) * 10 + down(0).unwrap_or(1)", 51),
            (
                "let mut t = 0; for i in 1..5 { t = t * 100 + twice(i).unwrap_or(99); } t",
                12239999,
            ),
            ("text(7).unwrap_or(1) * 10 + text(70).unwrap_or(1)", 71),
            (
                "let s = \"12,0,x,345\"; let mut pos = 0; let mut t = 0;
                 while pos < s.len() {
                     t = t * 1000 + s.parse_u64_at(pos).unwrap_or(777);
                     pos = s.find_byte(44, pos).unwrap_or(s.len()) + 1;
                 }
                 t",
                12000777345,
            ),
            (
                "let kept = at([1, 2], 2); let other = kept; if other.is_some() { kept.unwrap_or(9) } else { 8 }",
                1,
            ),
        ],
    );
    engines::agree_all(
        items,
        "Task",
        &[(
            "let mut left = 1; let mut t = 0; par_for i in 0..20 reduce(+: t) { t += at([3, 4], i).unwrap_or(1); } t + left",
            20,
        )],
    );
}
