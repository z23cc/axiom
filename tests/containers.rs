//! Every engine makes and frees the same containers, and holds the same elements in them.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::ENGINES;

const DECLS: &str = "module m
enum Holder { Full { v: Vec }, Empty }
struct Post { id: u64 }
impl Post { fn send(self, v: Vec) -> u64 { v.len() } }
fn mk(k: u64) -> Vec { let mut v: Vec = Vec.new(); v.push(k); v }
fn open(b: Holder) -> u64 { match b { Holder.Full(f) => f.v.len(), Holder.Empty => 0, } }
fn len(v: Vec) -> u64 { v.len() }
fn floats(v: Vec<f64>) -> u64 { v.len() }
fn eat(take v: Vec) -> u64 { v.len() }
fn note(c: Channel<u64>) -> u64 { c.send(1); 1 }";

fn runs(items: &str, value: &str) {
    engines::runs(&format!("{DECLS}\n{items}"), ENGINES, value);
}

/// Each entry of `bodies` is the body of a function of `k` and `w`, and the number of containers
/// that it makes. It must free all of them.
fn frees(bodies: &[(String, u64)]) {
    let mut items = String::new();
    let mut calls = String::new();
    for (i, (body, made)) in bodies.iter().enumerate() {
        items += &format!("fn f{i}(k: u64, w: Vec) -> u64 {{ {body} }}\n");
        calls += &format!(
            "let l{i} = Mem.live_allocs(); let d{i} = Mem.freed_allocs();
             let r{i} = f{i}(1, w) + f{i}(2, w);
             if Mem.live_allocs() != l{i} || Mem.freed_allocs() - d{i} != {} {{
                 return {i} * 10000 + (Mem.live_allocs() + 50 - l{i}) * 100 + Mem.freed_allocs() - d{i};
             }}\n",
            2 * made
        );
    }
    // A failure is the number of the body, 50 plus what is still live, and what was freed.
    runs(
        &format!(
            "{items}fn main() -> u64 {{ let mut w: Vec = Vec.new(); w.push(7); w.push(8);\n{calls} 77777777 }}"
        ),
        "77777777",
    );
}

#[test]
fn every_engine_frees_what_an_expression_makes() {
    for made in [
        "mk(k)",
        "[k, 2]",
        "w.map(|x| x + k)",
        // The stages of a chain make one vector together.
        "w.map(|x| x + 1).filter(|x| x > k).map(|x| x * 2)",
    ] {
        let bodies = [
            ("let v: Vec = @; v.len()", 1),
            ("let v = @; if v.len() > 0 { return 3; } 4", 1),
            ("len(@) + len(@)", 2),
            ("eat(take @)", 1),
            ("if k > 0 && len(@) > 0 { 5 } else { 6 }", 1),
            ("if k > 9 && len(@) > 0 { 5 } else { 6 }", 0),
            ("let mut a = 0; for x in @ { a = a + x; } a", 1),
            ("let mut a = 0; for x in @ { if x > 0 { return a; } } a", 1),
            ("let mut a = 0; for i in 0..len(@) { a = a + i; } a", 1),
            (
                "let mut i = 0; while i < 2 && len(@) > 0 { i = i + 1; } i",
                2,
            ),
            // The channel is a container, too.
            (
                "let c: Channel = Channel.new(); c.send(len(@)); c.recv()",
                2,
            ),
        ];
        frees(&bodies.map(|(body, n)| (body.replace('@', made), n)));
    }
    let bodies = [
        (
            "open(Holder.Full { v: mk(k) }) + open(Holder.Full { v: [k] })",
            2,
        ),
        (
            "let c: Channel = Channel.new();
             spawn { c.send(len(mk(k)) + len([k, 2])); }
             Task.join_all(); c.recv()",
            3,
        ),
        (
            "let mut v: Vec = Vec.with_capacity(len(mk(k)));
             v.reserve(len([k, 2, 3])); v.push(k); v.sum()",
            3,
        ),
        ("len(Vec.with_capacity(k))", 1),
        ("let v = if k > 1 { mk(k) } else { [k, 2] }; v.len()", 1),
        ("let v = match k { 1 => [k], _ => [k, 2], }; v.len()", 1),
        (
            "match k { x if len([x]) > 5 => 1, x if len(mk(x)) > 0 => 2, _ => 3, }",
            2,
        ),
        // This is not the `send` of a channel, so the caller still owns the argument.
        (
            "let p = Post { id: 1 }; p.send(mk(k)) + p.send([k, 2]) + p.send(w)",
            2,
        ),
        ("w.map(|x| x + 1).sum()", 0),
        (
            "w.filter(|x| x > k).map(|x| x * 2).fold(0, |a, x| a + x)",
            0,
        ),
        ("w.filter(|x| x > 7).len()", 1),
        // These vectors get their type from the parameter, and then have to be freed by the caller.
        ("floats(Vec.new())", 1),
        ("floats([])", 1),
        ("floats([1.5])", 1),
    ];
    frees(&bodies.map(|(body, n)| (body.to_string(), n)));
}

#[test]
fn a_literal_is_made_each_time_that_it_is_reached() {
    for (body, value) in [
        (
            "let mut i: u64 = 0;
             while sum([i, 0]) < 3 { i = i + 1; if i > 50 { return 99; } }
             i",
            "3",
        ),
        (
            "let c: Channel<u64> = Channel.new();
             let v = match len([1]) { 1 => [note(c)], _ => [note(c), note(c)], };
             c.len() * 10 + v.len()",
            "11",
        ),
        (
            "let c: Channel<u64> = Channel.new();
             let a = len([1]) > 1 && len([note(c)]) > 0;
             let b = len([1]) > 0 || len([note(c)]) > 0;
             if a || !b { 99 } else { c.len() }",
            "0",
        ),
    ] {
        runs(
            &format!("fn sum(v: Vec) -> u64 {{ v.sum() }}\nfn main() -> u64 {{ {body} }}"),
            value,
        );
    }
}

#[test]
fn a_compact_vector_is_packed_in_every_place() {
    // 300 does not fit into a `u8`, and 0.1 is another number as an `f32`.
    for (items, value) in [
        (
            "fn new() -> Vec<u8> { Vec.new() }
             fn main() -> u64 { let mut v = new(); v.push(300); v.sum() + v.bytes() * 1000 }",
            "1044",
        ),
        (
            "fn main() -> u64 { let v: Vec<u8> = [1, 2, 300]; v.sum() + v.bytes() * 1000 }",
            "3047",
        ),
        (
            "struct P { a: Vec<u8>, b: Vec<f32> }
             fn main() -> u64 {
                 let mut p = P { a: Vec.new(), b: Vec.new() };
                 p.a.push(300); p.b.push(0.1);
                 if p.b.get(0) == 0.1 { 1 } else { p.a.get(0) }
             }",
            "44",
        ),
        (
            "fn main() -> u64 {
                 let mut v: Vec<u8> = Vec<u8>.new(); v.push(300);
                 v = Vec.new(); v.push(299); v.sum()
             }",
            "43",
        ),
        (
            "fn new() -> Vec<f32> { Vec.new() }
             fn main() -> u64 { let mut v = new(); v.push(0.1); if v.get(0) == 0.1 { 1 } else { v.bytes() } }",
            "4",
        ),
        (
            "fn main() -> u64 { let v: Vec<f32> = [0.1, 0.5]; if v.get(0) == 0.1 { 1 } else { v.bytes() } }",
            "8",
        ),
    ] {
        runs(items, value);
    }
    let bodies = [
        ("let v: Vec<u8> = [k, 300]; v.len()", 1),
        ("let v: Vec<f32> = [1.5]; v.len()", 1),
        (
            "let mut n = 0; arena { let mut v: Vec<u8> = Vec.new(); v.push(k); n = v.len(); } n",
            0,
        ),
    ];
    frees(&bodies.map(|(body, n)| (body.to_string(), n)));
}
