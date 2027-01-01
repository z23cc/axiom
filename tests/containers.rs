//! Every engine makes and frees the same containers, and holds the same elements in them.
use crate::engines;
use crate::support;
use axiom::{check::check_module, parser::parse_module};
use engines::ENGINES;

const DECLS: &str = "module m
enum Holder { Full { v: Vec<u64> }, Empty }
struct Post { id: u64 }
impl Post { fn send(self, v: Vec<u64>) -> u64 { v.len() } }
fn mk(k: u64) -> Vec<u64> { let mut v: Vec<u64> = Vec.new(); v.push(k); v }
struct Pair { v: Vec<u64>, n: u64 }
struct Nest { p: Pair }
struct Port { c: Channel<Vec<u64>> }
struct Hub { p: Port, m: Map<u64, Vec<u64>> }
fn pair(k: u64) -> Pair { new Pair { v: [k, 1], n: k } }
fn nest(k: u64) -> Nest { new Nest { p: pair(k) } }
fn open(b: Holder) -> u64 { match b { Holder.Full as f => f.v.len(), Holder.Empty => 0, } }
fn len(v: Vec<u64>) -> u64 { v.len() }
fn floats(v: Vec<f64>) -> u64 { v.len() }
fn eat(take v: Vec<u64>) -> u64 { v.len() }
fn note(c: Channel<u64>) -> u64 uses { Task } { c.send(1); 1 }";

fn runs(items: &str, value: &str) {
    engines::runs(&format!("{DECLS}\n{items}"), ENGINES, value);
}

/// Each entry of `bodies` is the body of a function of `k` and `w`, and the number of containers
/// that it makes. It must free all of them.
fn frees(bodies: &[(String, u64)]) {
    let mut items = String::new();
    let mut calls = String::new();
    for (i, (body, made)) in bodies.iter().enumerate() {
        items += &format!("fn f{i}(k: u64, w: Vec<u64>) -> u64 uses {{ Task }} {{ {body} }}\n");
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
            "{items}fn main() -> u64 uses {{ Mem, Task }} {{ let mut w: Vec<u64> = Vec.new(); w.push(7); w.push(8);\n{calls} 77777777 }}"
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
        // A loop over a pipeline makes no vector.
        let in_loop = u64::from(!made.starts_with("w."));
        let bodies = [
            ("let v: Vec<u64> = @; v.len()", 1),
            ("let v = @; if v.len() > 0 { return 3; } 4", 1),
            ("len(@) + len(@)", 2),
            ("eat(take @)", 1),
            ("if k > 0 && len(@) > 0 { 5 } else { 6 }", 1),
            ("if k > 9 && len(@) > 0 { 5 } else { 6 }", 0),
            ("let mut a = 0; for x in @ { a = a + x; } a", in_loop),
            (
                "let mut a = 0; for x in @ { if x > 0 { return a; } } a",
                in_loop,
            ),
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
            // Whoever receives a message owns it.
            (
                "let c: Channel<Vec<u64>> = Channel.new(); c.send(@); let v: Vec<u64> = c.recv(); v.len()",
                2,
            ),
            (
                "let c: Channel<Vec<u64>> = Channel.new(); let mut a = 0;
                 for i in 0..3 { c.send(@); }
                 for i in 0..3 { let v: Vec<u64> = c.recv(); a = a + v.len(); } a",
                4,
            ),
            (
                "let p = new Port { c: Channel.new() }; p.c.send(@); let v: Vec<u64> = p.c.recv(); v.len()",
                2,
            ),
        ];
        frees(&bodies.map(|(body, n)| (body.replace('@', made), n)));
    }
    let bodies = [
        (
            "open(new Holder.Full { v: mk(k) }) + open(new Holder.Full { v: [k] })",
            2,
        ),
        (
            "let c: Channel = Channel.new();
             spawn { c.send(len(mk(k)) + len([k, 2])); }
             Task.join_all(); c.recv()",
            3,
        ),
        (
            "let mut v: Vec<u64> = Vec.with_capacity(len(mk(k)));
             v.reserve(len([k, 2, 3])); v.push(k); v.wrapping_sum()",
            3,
        ),
        ("len(Vec.with_capacity(k))", 1),
        ("let v = if k > 1 { mk(k) } else { [k, 2] }; v.len()", 1),
        ("let v = match k { 1 => [k], _ => [k, 2], }; v.len()", 1),
        (
            "match k { let x if len([x]) > 5 => 1, let x if len(mk(x)) > 0 => 2, _ => 3, }",
            2,
        ),
        // This is not the `send` of a channel, so the caller still owns the argument.
        (
            "let p = new Post { id: 1 }; p.send(mk(k)) + p.send([k, 2]) + p.send(w)",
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
        (
            "let c: Channel<Vec<u64>> = Channel.new();
             spawn { c.send([k, 2]); } let v: Vec<u64> = c.recv(); Task.join_all(); v.len()",
            2,
        ),
        // The loop reads the vector after the statement that made its owner.
        ("let mut a = 0; for x in pair(k).v { a = a + x; } a", 1),
        (
            "let mut a = 0; for x in new Pair { v: [k, 2], n: k }.v { a = a + x; } a",
            1,
        ),
        ("let mut a = 0; for x in nest(k).p.v { a = a + x; } a", 1),
        ("for x in pair(k).v { if x > 0 { return x; } } 9", 1),
        (
            "let mut a = 0; for i in 0..3 { for x in pair(i).v { a = a + x; } } a",
            3,
        ),
    ];
    frees(&bodies.map(|(body, n)| (body.to_string(), n)));
}

#[test]
fn a_loop_reads_the_elements_of_a_result() {
    for (body, value) in [
        (
            "let mut a = 0; for x in pair(5).v { a = a * 100 + x; } a",
            "501",
        ),
        (
            "let mut a = 0; for x in nest(5).p.v { for y in pair(x).v { a = a * 10 + y; } } a",
            "5111",
        ),
        (
            "let c: Channel = Channel.new();
             spawn { for x in pair(5).v { c.send(x); } }
             Task.join_all(); c.recv() * 10 + c.recv()",
            "51",
        ),
        // The variable has the type of an element.
        (
            "let mut a = 0.0; for x in row().f { a = a * 2.0 + x; } if a == 5.5 { 1 } else { 0 }",
            "1",
        ),
        (
            "let v = halves(); let mut a = 0.0; for x in v { a = a + x / 2.0; } if a == 2.0 { 1 } else { 0 }",
            "1",
        ),
        (
            "let mut a = 0; for x in row().s { a = a * 10 + Str.len(x); } a",
            "23",
        ),
        (
            "let mut a = 0; for x in row().b { a = a * 100 + x; } a",
            "144",
        ),
    ] {
        runs(
            &format!(
                "struct Row {{ f: Vec<f64>, s: Vec<str>, b: Vec<u8> }}
                 fn halves() -> Vec<f64> {{ [1.5, 2.5] }}
                 fn row() -> Row {{
                     let mut b: Vec<u8> = Vec.new(); b.push(1); b.push(299 + 1);
                     new Row {{ f: halves(), s: [\"ab\", \"abc\"], b: b }}
                 }}
                 fn main() -> u64 uses {{ Task }} {{ {body} }}"
            ),
            value,
        );
    }
}

#[test]
fn a_message_can_be_a_literal() {
    for (body, value) in [
        (
            "let c: Channel<Vec<u64>> = Channel.new(); c.send([4, 2]); c.send([]); c.send([5]);
             let u: Vec<u64> = c.recv(); let v: Vec<u64> = c.recv(); let w: Vec<u64> = c.recv();
             u.get(0) * 1000 + u.len() * 100 + v.len() * 10 + w.get(0)",
            "4205",
        ),
        (
            "let c: Channel<Vec<str>> = Channel.new(); c.send([\"ab\", \"abc\"]);
             let v: Vec<str> = c.recv(); Str.len(v.get(1)) * 10 + v.len()",
            "32",
        ),
        (
            "let c: Channel<Vec<f64>> = Channel.new(); c.send([1.5, 2.5]);
             let v: Vec<f64> = c.recv(); if v.sum() == 4.0 { 1 } else { 0 }",
            "1",
        ),
        // The channel gives the literal its type. 300 does not fit into a `u8`.
        (
            "let c: Channel<Vec<f64>> = Channel.new(); c.send([1, 2]); c.send([]); c.send([1, 0.5]);
             let u: Vec<f64> = c.recv(); let mut v: Vec<f64> = c.recv(); let w: Vec<f64> = c.recv();
             v.push(4.5); if u.sum() + v.sum() + w.sum() == 9.0 { 1 } else { 0 }",
            "1",
        ),
        (
            "let c: Channel<Vec<u8>> = Channel.new(); let n = Channel.new().len(); c.send([1, 299 + 1]);
             c.send(if n > 0 { [9] } else { [2, 299 + 1] }); c.send(match n { 0 => [3, 299 + 1], _ => [9] });
             let u: Vec<u8> = c.recv(); let v: Vec<u8> = c.recv(); let w: Vec<u8> = c.recv();
             u.wrapping_sum() * 10000 + v.wrapping_sum() * 100 + w.wrapping_sum()",
            "454647",
        ),
        // The channel and the map are fields.
        (
            "let mut hub = new Hub { p: new Port { c: Channel.new() }, m: Map.new() };
             hub.p.c.send([4, 2]); hub.p.c.send(mk(6)); hub.m.set(1, [7, 3]); hub.m.set(2, mk(5));
             let u: Vec<u64> = hub.p.c.recv(); let v: Vec<u64> = hub.p.c.recv();
             u.get(1) * 1000 + v.get(0) * 100 + hub.m.get(1).get(0) * 10 + hub.m.get(2).get(0)",
            "2675",
        ),
        (
            "let b = new Bytes { c: Channel.new() }; b.c.send([1, 299 + 1]);
             let v: Vec<u8> = b.c.recv(); v.wrapping_sum()",
            "45",
        ),
        // The arguments are still made from left to right.
        (
            "let c: Channel = Channel.new();
             let n = second(tell(c, 1), [tell(c, 2), tell(c, 3)]);
             c.recv() * 1000 + c.recv() * 100 + c.recv() * 10 + n",
            "1232",
        ),
    ] {
        runs(
            &format!(
                "struct Bytes {{ c: Channel<Vec<u8>> }}
                 fn tell(c: Channel, x: u64) -> u64 uses {{ Task }} {{ c.send(x); x }}
                 fn second(a: u64, v: Vec<u64>) -> u64 {{ v.len() }}
                 fn main() -> u64 uses {{ Task }} {{ {body} }}"
            ),
            value,
        );
    }
}

/// A function that is called in a loop, and a round of a loop that makes a string, can have an
/// arena, which is freed at their end. What `put` gives away is read after that.
#[test]
fn a_message_outlives_the_function_that_sends_it() {
    for (elem, items, read) in [
        (
            "Vec<u64>",
            "fn put(c: Channel<Vec<u64>>, gate: Channel, i: u64) -> u64 uses { Task } { c.send([i, i + 1]); i }",
            "x.wrapping_sum()",
        ),
        (
            "Vec<u64>",
            "fn give(c: Channel<Vec<u64>>, i: u64) -> u64 uses { Task } { let v = [i, i + 1]; c.send(take v); i }
             fn put(c: Channel<Vec<u64>>, gate: Channel, i: u64) -> u64 uses { Task } { let w = [i, 1]; give(c, i) + w.len() }",
            "x.wrapping_sum()",
        ),
        (
            "str",
            "fn put(c: Channel<str>, gate: Channel, i: u64) -> u64 uses { Task } { let w = [i, i + 1]; c.send(f\"{w.wrapping_sum()}\"); i }",
            "Str.to_u64(x)",
        ),
        (
            "str",
            "fn start(c: Channel<str>, gate: Channel, t: str) -> u64 uses { Task } { spawn { let go = gate.recv(); c.send(t); } 1 }
             fn put(c: Channel<str>, gate: Channel, i: u64) -> u64 uses { Task } { let w = [i, i + 1]; start(c, gate, f\"{w.wrapping_sum()}\") }",
            "Str.to_u64(x)",
        ),
        (
            "str",
            "struct Office { id: u64 }
             impl Office { fn deliver(self, c: Channel<str>) -> u64 uses { Task } { c.send(f\"{self.id}\"); 1 } }
             fn put(c: Channel<str>, gate: Channel, i: u64) -> u64 uses { Task } { let o = new Office { id: i + i + 1 }; o.deliver(c) }",
            "Str.to_u64(x)",
        ),
    ] {
        runs(
            &format!(
                "{items}
                 fn main() -> u64 uses {{ Task }} {{
                     let c: Channel<{elem}> = Channel.new(); let gate: Channel = Channel.new();
                     let mut n = 0; for i in 0..4 {{ n = n + put(c, gate, Str.to_u64(f\"{{i * 10}}\")); }}
                     for i in 0..4 {{ gate.send(i); }}
                     let mut s = 0; for i in 0..4 {{ let x: {elem} = c.recv(); s = s + {read}; }}
                     s
                 }}"
            ),
            "124",
        );
    }
    // The JIT has no tables.
    engines::runs(
        "module m
         table Names { id: u64, name: str }
         fn put(i: u64) -> u64 uses { Names } { let w = [i, i + 1]; let k = Names.insert(i, f\"{w.wrapping_sum()}\"); w.len() }
         fn main() -> u64 uses { Names } {
             let mut n = 0; for i in 0..4 { n = n + put(i); }
             let mut s = 0; for i in 0..4 { s = s * 10 + Str.to_u64(Names[i].name); }
             s
         }",
        &[
            &["run"],
            &["build", "--target", "native", "-o", "./prog", "--run"],
        ],
        "1357",
    );
}

#[test]
fn a_field_keeps_what_a_round_of_a_loop_gives_it() {
    for (give, read) in [
        ("p.names.push(f\"{i}\");", "let x: str = p.names.get(i);"),
        ("p.m.set(i, f\"{i}\");", "let x: str = p.m.get(i);"),
        ("p.c.send(f\"{i}\");", "let x: str = p.c.recv();"),
        // The vector grows, and its new memory has to stay.
        (
            "p.v.push(Str.to_u64(f\"{i}\"));",
            "let x = f\"{p.v.get(i)}\";",
        ),
    ] {
        runs(
            &format!(
                "struct Room {{ names: Vec<str>, m: Map<u64, str>, c: Channel<str>, v: Vec<u64> }}
                 fn main() -> u64 uses {{ Task }} {{
                     let names: Vec<str> = Vec.new_str();
                     let mut p = new Room {{ names: names, m: Map<u64, str>.new(), c: Channel.new(), v: Vec.new() }};
                     for i in 0..400 {{ {give} }}
                     let mut s = 0; for i in 0..400 {{ {read} s = s + Str.to_u64(x); }}
                     s
                 }}"
            ),
            "79800",
        );
    }
}

/// Strings lie side by side in an arena, and each of them ends with a zero byte.
#[test]
fn a_string_does_not_run_into_the_next_one() {
    for made in [
        "Str.slice(text, 0, i)",
        "Str.concat(Str.slice(text, 0, i - 1), Str.slice(text, i - 1, i))",
        "Str.trim(padded)",
        "Str.replace(part, \"a\", \"a\")",
        "f\"{Str.slice(text, 0, i - 1)}{Str.slice(text, i - 1, i)}\"",
    ] {
        runs(
            &format!(
                "fn main() -> u64 {{
                     let text = \"abcdefghijklmnopqrstuvwxyz\"; let mut good = 0;
                     for i in 1..27 {{
                         let part = Str.slice(text, 0, i); let padded = f\" {{part}} \";
                         arena {{
                             let a = {made}; let b = Str.concat(\"1234567\", \"8\");
                             if Str.eq(a, part) && Str.eq(b, \"12345678\") {{ good = good + 1; }}
                         }}
                     }}
                     good
                 }}"
            ),
            "26",
        );
    }
}

#[test]
fn a_method_of_a_field_takes_every_kind_of_argument() {
    for (body, value) in [
        (
            "let i: u64 = 1; if t.len() > 1 { p.v.get(i) } else { 0 }",
            "2",
        ),
        ("let i: u64 = 1; p.v.push([5, 7].get(i)); p.v.get(2)", "7"),
        (
            "p.v.push(t[1]); p.v.push([5, 7].len()); p.v.get(2) * 10 + p.v.get(3)",
            "42",
        ),
        ("p.v.set(0, len([1, 2, 3])); p.v.wrapping_sum()", "5"),
    ] {
        runs(
            &format!(
                "fn main() -> u64 {{
                     let t: Vec<u64> = [3, 4]; let mut p = new Pair {{ v: [1, 2], n: 0 }}; {body}
                 }}"
            ),
            value,
        );
    }
}

#[test]
fn an_assignment_and_a_call_read_from_left_to_right() {
    let vec = "let mut v = [5, 0, 0];";
    let map = "let mut m = Map<u64, u64>.new(); m[0] = 5;";
    for (body, value) in [
        (
            format!("{vec} let mut c = 0; v[log(mut c, 1)] = log(mut c, 2); c"),
            "12",
        ),
        (
            format!("{map} let mut c = 0; m[log(mut c, 1)] = log(mut c, 2); c"),
            "12",
        ),
        (
            "let mut s = new S { n: 1 }; s.add(s.bump())".to_string(),
            "1",
        ),
        // A container and the receiver of a `mut self` method are read after the arguments.
        (
            "let mut s = new S { n: 1 }; s.grow(s.bump())".to_string(),
            "50",
        ),
        (format!("{vec} v.get(renew(mut v))"), "99"),
        (format!("{vec} v[renew(mut v)] = 77; v[0]"), "77"),
        (format!("{vec} v.set(renew(mut v), 77); v[0]"), "77"),
        (format!("{vec} v.push(renew(mut v)); v.len()"), "2"),
        (format!("{vec} v.fold(raise(mut v), |a, x| a + x)"), "100"),
    ] {
        runs(
            &format!(
                "struct S {{ n: u64 }}
                 impl S {{
                     fn bump(mut self) -> u64 {{ self.n = 50; 0 }}
                     fn add(self, k: u64) -> u64 {{ self.n + k }}
                     fn grow(mut self, k: u64) -> u64 {{ self.n = self.n + k; self.n }}
                 }}
                 fn log(mut c: u64, n: u64) -> u64 {{ c = c * 10 + n; n }}
                 fn renew(mut v: Vec<u64>) -> u64 {{ v = [99]; 0 }}
                 fn raise(mut v: Vec<u64>) -> u64 {{ v[0] = 100; 0 }}
                 fn main() -> u64 {{ {body} }}"
            ),
            value,
        );
    }
}

#[test]
fn a_vector_keeps_the_type_of_its_elements_after_a_generic_call() {
    for (body, value) in [
        (
            "let mut v: Vec<u8> = Vec.new_u8(); v.push(1); size(v); v.push(299 + 1); v[1] + v.bytes() * 100",
            "244",
        ),
        (
            "let mut v: Vec<f64> = [1.5, 2.25]; size(v); if v.sum() > 3.0 { 1 } else { 0 }",
            "1",
        ),
        (
            r#"let mut v: Vec<str> = ["b", "a"]; size(v); v.sort(); if Str.eq(v[0], "a") { 1 } else { 0 }"#,
            "1",
        ),
        ("let v = [[1], [2, 3]]; v.len()", "2"),
    ] {
        runs(
            &format!(
                "fn size<T>(v: Vec<T>) -> u64 {{ v.len() }}
                 fn main() -> u64 {{ {body} }}"
            ),
            value,
        );
    }
}

/// First the key, then the value, and then the old element.
#[test]
fn every_engine_reads_an_element_after_the_key_and_the_value() {
    for (body, value) in [
        ("let mut v = [5]; v[0] += wipe(mut v); v[0]", 101),
        (
            "let mut m = Map<u64, u64>.new(); m[0] = 5; m[0] += wipe_map(mut m); m[0]",
            101,
        ),
    ] {
        let source = format!(
            "module m
             fn wipe(mut v: Vec<u64>) -> u64 {{ v[0] = 100; 1 }}
             fn wipe_map(mut m: Map<u64, u64>) -> u64 {{ m[0] = 100; 1 }}
             fn main() -> u64 {{ {body} }}"
        );
        engines::agree(&source, value);
    }

    // Wasm has no tables.
    for (op, value) in [("=", "122"), ("+=", "128")] {
        let source = format!(
            "module m
             table T {{ n: u64 }}
             fn log(mut c: u64, n: u64) -> u64 {{ c = c * 10 + n; n }}
             fn main() -> u64 uses {{ T }} {{
                 T.insert(5); T.insert(6); let mut c = 0;
                 T[log(mut c, 1)].n {op} log(mut c, 2);
                 c * 10 + T[1].n
             }}"
        );
        engines::runs(&source, engines::ALL, value);
    }
}

/// The call that gives the first value can change the vector.
#[test]
fn a_fold_reads_the_vector_after_the_first_value() {
    let source = "module m
        fn renew(mut v: Vec<u64>) -> u64 { v = [99]; 0 }
        fn main() -> u64 { let mut v = [5]; v.fold(renew(mut v), |a, x| a + x) }";
    engines::agree(source, 99);
}

#[test]
fn a_map_takes_memory_for_its_entries_and_not_for_its_capacity() {
    for capacity in ["1099511627776", "576460752303423487"] {
        let source = format!(
            "module m
             fn main() -> u64 {{ let m = Map<u64, u64>.with_capacity({capacity}); m.len() }}"
        );
        engines::runs(&source, engines::ALL, "0");
    }
}

#[test]
fn a_map_without_the_key_has_only_the_zero_of_a_scalar_or_a_text() {
    for (ty, value) in [
        ("Post", "new Post { id: 5 }"),
        ("Light", "Light.On"),
        ("Vec<u64>", "[5]"),
        ("Map<u64, u64>", "Map.new()"),
        ("Option<u64>", "None"),
        ("(u64, u64)", "(1, 2)"),
    ] {
        for read in ["m[2]", "m.get(2)"] {
            let source = format!(
                "{DECLS}\nenum Light {{ On, Off }}
                 fn main() -> u64 {{
                     let mut m = Map<u64, {ty}>.new(); m.set(1, {value}); let x = {read}; 7
                 }}"
            );
            for args in engines::ALL {
                let exit = if args[0] == "run" { 1 } else { 102 };
                let (out, err) = support::cli(&source, args, exit);
                let fault = "the key is not in the map";
                assert!(err.contains(fault), "{args:?} {ty} {read}\n{out}{err}");
            }
        }
    }
    for (ty, body, value) in [
        ("Post", "m.get_or(2, new Post { id: 4 }).id", "4"),
        ("Vec<u64>", "m.get_or(2, [4, 5]).len()", "2"),
        (
            "Post",
            "m[2] = new Post { id: 5 }; m[2].id + m.get(2).id",
            "10",
        ),
    ] {
        let source =
            format!("{DECLS}\nfn main() -> u64 {{ let mut m = Map<u64, {ty}>.new(); {body} }}");
        engines::runs(&source, &[&["run"]], value);
    }
    for (ty, step, zero, new) in [
        ("u64", "4", "0", "4"),
        ("i64", "-4", "0", "-4"),
        ("f64", "1.5", "0.0", "1.5"),
    ] {
        let source = format!(
            "module m
             fn main() -> u64 {{
                 let mut m = Map<u64, {ty}>.new(); m[3] += {step};
                 if m[1] == {zero} && m.get(2) == {zero} && m[3] == {new} && m.len() == 1 {{ 7 }} else {{ 0 }}
             }}"
        );
        engines::runs(&source, engines::ALL, "7");
    }
    for (ty, zero) in [("bool", "false"), ("str", "\"\"")] {
        let source = format!(
            "module m
             fn main() -> u64 {{
                 let m = Map<u64, {ty}>.new(); if m[1] == {zero} && m.get(2) == {zero} {{ 7 }} else {{ 0 }}
             }}"
        );
        engines::runs(&source, engines::ALL, "7");
    }
}

/// Every NaN comes last, and two zeros keep their order.
#[test]
fn every_engine_sorts_fractions_in_the_same_order() {
    for (list, digit, value) in [
        (
            "[3.0, nan, 1.0, -nan, 2.0]",
            "if x == 1.0 { 1 } else if x == 2.0 { 2 } else if x == 3.0 { 3 } else { 9 }",
            12399,
        ),
        ("[z, -z]", "if 1.0 / x > 0.0 { 1 } else { 2 }", 12),
        ("[-z, z]", "if 1.0 / x > 0.0 { 1 } else { 2 }", 21),
    ] {
        let source = format!(
            "module m
             fn main() -> u64 {{
                 let z = 0.0; let nan = z / z;
                 let mut v: Vec<f64> = {list}; v.sort();
                 let mut digits = 0; for x in v {{ digits = digits * 10 + {digit}; }} digits
             }}"
        );
        engines::agree(&source, value);
    }
}

/// The sort divides a list with more than 17 elements. Zeros of both signs show its steps.
#[test]
fn every_engine_sorts_long_lists_in_the_same_order() {
    let source = "module m
        fn digit(x: f64) -> u64 {
            if x != x { 5 } else if x == 0.0 { if 1.0 / x > 0.0 { 3 } else { 2 } }
            else if x < 0.0 { if x == -1.5 { 1 } else { 0 } } else if x == 1.5 { 4 } else { 6 }
        }
        fn main() -> u64 {
            let z = 0.0; let nan = z / z;
            let some: Vec<f64> = [nan, -z, 1.0 / z, z, -nan, -1.5, z, 1.5, -1.0 / z, -z];
            let mut h: u64 = 0; let mut r: u64 = 1;
            for n in [2, 16, 17, 18, 40, 100, 1000] {
                let mut v = Vec<f64>.new(); let mut w = Vec<u64>.new(); let mut t = Vec<str>.new();
                for i in 0..n {
                    r = (r * 1103515245 + 12345) % 2147483648;
                    v.push(some[r / 65536 % 10]);
                    w.push(r % 2 * 18446744073709551000 + r % 97);
                    let mut b = StrBuf.new(); b.push_u64(r % 1013); t.push(b.as_str());
                }
                v.sort(); w.sort(); t.sort();
                for i in 0..n {
                    h = (h * 31 + digit(v[i]) * 1000 + w[i] % 1009 + Str.to_u64(t[i])) % 1000000007;
                }
            }
            h
        }";
    engines::agree(source, 617056823);
}

/// The native engines have another order for a key that comes back and for keys of type `str`.
#[test]
fn the_interpreter_keeps_the_order_of_insertion_in_a_map() {
    for (change, pairs, keys, values) in [
        ("", "311223", "312", "123"),
        ("m[K3] = 9;", "391223", "312", "923"),
        ("m.remove(K1); m[K1] = 9;", "312319", "321", "139"),
    ] {
        for ty in ["u64", "str"] {
            let [pair, key] = match ty {
                "u64" => ["k * 10 + v", "k"],
                _ => ["Str.to_u64(k) * 10 + v", "Str.to_u64(k)"],
            };
            for (list, step, value) in [
                ("(k, v) in m", format!("d * 100 + {pair}"), pairs),
                ("k in m.keys()", format!("d * 10 + {key}"), keys),
                ("v in m.values()", "d * 10 + v".to_string(), values),
            ] {
                let mut source = format!(
                    "module m
                     fn main() -> u64 {{
                         let mut m = Map<{ty}, u64>.new(); m[K3] = 1; m[K1] = 2; m[K2] = 3;
                         {change} let mut d = 0; for {list} {{ d = {step}; }} d
                     }}"
                );
                for key in ["1", "2", "3"] {
                    let literal = match ty {
                        "u64" => key.to_string(),
                        _ => format!("{key:?}"),
                    };
                    source = source.replace(&format!("K{key}"), &literal);
                }
                engines::runs(&source, &[&["run"]], value);
            }
        }
    }
}

/// The native engines replace the rows.
#[test]
fn the_interpreter_fills_a_table_after_its_rows() {
    let source = "module m
        table T { a: u64, s: str, b: bool }
        fn main() -> u64 uses { T } {
            T.insert(9, \"old\", true); T.fill_seq(2, 5);
            let mut digits = 0;
            for i in 0..T.len() {
                digits = digits * 100 + T[i].a * 10 + T[i].s.len() + if T[i].b { 1 } else { 0 };
            }
            digits
        }";
    engines::runs(source, &[&["run"]], "945060");
}

#[test]
fn an_integer_becomes_a_float_in_a_vector_of_floats() {
    for (body, value) in [
        ("v.push(1); v.push(2.5); v.sum() == 4.0", "1"),
        ("v.push(k); v.push(0.5); v.sum() == 4.0", "1"),
        ("v.set(0, 7); v.sum() == 7.0", "1"),
        ("v.set(0, k); v.get(0) == 3.0", "1"),
    ] {
        runs(
            &format!(
                "fn holds(k: u64) -> bool {{ let mut v: Vec<f64> = [0.5]; {body} }}
                 fn main() -> u64 {{ if holds(3) {{ 1 }} else {{ 0 }} }}"
            ),
            value,
        );
    }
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
            &format!(
                "fn sum(v: Vec<u64>) -> u64 {{ v.wrapping_sum() }}\nfn main() -> u64 uses {{ Task }} {{ {body} }}"
            ),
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
             fn main() -> u64 { let mut v = new(); v.push(299 + 1); v.wrapping_sum() + v.bytes() * 1000 }",
            "1044",
        ),
        (
            "fn main() -> u64 { let v: Vec<u8> = [1, 2, 299 + 1]; v.wrapping_sum() + v.bytes() * 1000 }",
            "3047",
        ),
        (
            "struct P { a: Vec<u8>, b: Vec<f32> }
             fn main() -> u64 {
                 let mut p = new P { a: Vec.new(), b: Vec.new() };
                 p.a.push(299 + 1); p.b.push(0.1);
                 if p.b.get(0) == 0.1 { 1 } else { p.a.get(0) }
             }",
            "44",
        ),
        (
            "fn main() -> u64 {
                 let mut v: Vec<u8> = Vec<u8>.new(); v.push(299 + 1);
                 v = Vec.new(); v.push(298 + 1); v.wrapping_sum()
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
        ("let v: Vec<u8> = [k, 299 + 1]; v.len()", 1),
        ("let v: Vec<f32> = [1.5]; v.len()", 1),
        (
            "let mut n = 0; arena { let mut v: Vec<u8> = Vec.new(); v.push(k); n = v.len(); } n",
            0,
        ),
    ];
    frees(&bodies.map(|(body, n)| (body.to_string(), n)));
}

#[test]
fn interleaved_arena_growth_preserves_values() {
    runs(
        r#"fn main() -> u64 {
            let mut result: u64 = 0;
            arena {
                let mut a = Vec.with_capacity(3);
                for i in 0..65 { a.push(i); }
                a.reserve(200);
                let mut b = Vec.with_capacity(1);
                b.push(77);
                a.reserve(300);
                b.push(99);
                result = a.get(64) + a.len() + b.get(0) + b.get(1);
            }
            result
        }"#,
        "305",
    );
}

#[test]
fn arena_map_updates_at_growth_threshold_preserve_keys() {
    runs(
        r#"fn main() -> u64 {
            let mut result: u64 = 0;
            arena {
                let mut m = Map.new();
                for i in 0..14 { m.set(i, i); }
                m.set(7, 55);
                m.remove(8);
                m.set(8, 80);
                m.set(14, 140);
                result = m.len() + m.get(7) + m.get(8) + m.get(14);
            }
            result
        }"#,
        "290",
    );
}

#[test]
fn reserve_only_for_fixed_fills_and_report_remaining_opportunities() {
    let report = axiom::mem_profile::profile_memory_source(
        r#"module fills
fn main() -> u64 {
    let mut a = Vec.new();
    for i in 0..40 { a.push(i); }
    let mut b = Vec.new();
    let mut j = 0;
    while j < 64 { b.push(j * 2); j += 1; }
    let mut c = Vec.new();
    for k in 0..100 { if k < 5 { c.push(k); } }
    a.len() + b.len() + c.len()
}"#,
        false,
    )
    .unwrap();
    let hints = report.hints.join("\n");
    assert!(
        hints.contains("Compiler applied Vec.with_capacity to 2"),
        "{hints}"
    );
    assert!(hints.contains("Pre-allocate `c`"), "{hints}");
    assert!(!hints.contains("Pre-allocate `a`") && !hints.contains("Pre-allocate `b`"));
}

#[test]
fn a_program_cannot_call_a_method_of_the_compiler() {
    // A type, a value of it, one of its elements, and its methods that check.
    let types = [
        ("Vec<u64>", "[1]", "1", "get set push"),
        ("Vec<i64>", "[-1]", "-1", "get set push"),
        ("Vec<f64>", "[1.5]", "1.5", "get set push"),
        ("Vec<f32>", "[1.5]", "1.5", "get set push"),
        ("Vec<u8>", "[1]", "1", "get set push"),
        ("Vec<bool>", "[true]", "true", "get set push"),
        ("Vec<str>", "[\"a\"]", "\"a\"", "get set push"),
        (
            "Vec<S>",
            "[new S { n: 1 }]",
            "new S { n: 1 }",
            "get set push",
        ),
        ("Vec<E>", "[E.A]", "E.A", "get set push"),
        ("Map<u64, u64>", "Map.new()", "1", "get set"),
        ("Channel<u64>", "Channel.new()", "1", ""),
        ("StrBuf", "StrBuf.new()", "1", ""),
        ("Tensor", "Tensor.fill(1, 1, 1.0)", "1.0", "get set"),
        ("str", "\"a\"", "1", ""),
        ("S", "new S { n: 1 }", "1", ""),
        ("E", "E.A", "1", ""),
        ("Option<u64>", "Some(1)", "1", ""),
        ("Key<T>", "T.insert(1, \"a\")", "1", ""),
    ];
    let table = "fn f() -> u64 uses { T } { @ 1 }".to_string();
    let generic = "fn f<G>(mut x: Vec<G>, e: G) -> u64 { @ 1 }".to_string();
    let mut receivers = vec![
        ("T", table.clone(), "1", ""),
        ("T[0].s", table, "1", ""),
        ("x", generic, "e", "get set push"),
    ];
    for (ty, value, element, checked) in types {
        for (receiver, items) in [
            (
                "x",
                format!("fn f() -> u64 uses {{ T, Task }} {{ let mut x: {ty} = {value}; @ 1 }}"),
            ),
            ("x", format!("fn f(mut x: {ty}) -> u64 {{ @ 1 }}")),
            (
                "h.x",
                format!("struct H {{ x: {ty} }} fn f(mut h: H) -> u64 {{ @ 1 }}"),
            ),
        ] {
            receivers.push((receiver, items, element, checked));
        }
    }

    let errors = |items: &str| {
        let source = format!(
            "module m\nstruct S {{ n: u64 }} enum E {{ A, B }} table T {{ n: u64, s: str }}\n{items}"
        );
        let mut found = axiom::check::check_module(&axiom::parser::parse_module(&source).unwrap());
        found.diagnostics.retain(|d| d.severity == "ERROR");
        found.diagnostics
    };
    let mut wrong = Vec::new();
    for (receiver, items, element, checked) in receivers {
        let good = errors(&items.replace('@', ""));
        assert!(good.is_empty(), "{items}\n{good:?}");
        for (method, args) in [
            ("get_unchecked", "0".to_string()),
            ("set_unchecked", format!("0, {element}")),
            ("push_unchecked", element.to_string()),
            ("__set_len", "0".to_string()),
            ("__drop", String::new()),
            ("__retain", String::new()),
        ] {
            let call = items.replace('@', &format!("{receiver}.{method}({args});"));
            let found = errors(&call);
            let advice = method
                .strip_suffix("_unchecked")
                .filter(|name| checked.split(' ').any(|c| c == *name))
                .map(|name| format!("use `{name}`; "));
            match &found[..] {
                [] => wrong.push(format!("ACCEPTED: {call}")),
                [d] if ["UNKNOWN_METHOD", "UNKNOWN_RECEIVER"].contains(&d.code.as_str())
                    && d.message.contains(&format!("{method}'"))
                    && d.suggestions.len() == usize::from(advice.is_some())
                    && d.suggestions
                        .iter()
                        .zip(&advice)
                        .all(|(s, a)| s.starts_with(a)) => {}
                _ => wrong.push(format!("OTHER ERROR: {call} {found:?}")),
            }
        }
    }
    assert!(wrong.is_empty(), "{}\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn a_read_of_an_empty_vector_is_refused_or_stops_on_every_engine() {
    let read = |method: &str| {
        format!("module m\nfn main() -> u64 {{ let v: Vec<u64> = Vec.new(); v.{method}(0) }}")
    };
    let source = read("get_unchecked");
    engines::refused(&source, "UNKNOWN_METHOD");
    let wasm: &[&str] = &["build", "--target", "wasm", "-o", "./prog.wasm"];
    for args in engines::ALL.iter().chain([&wasm]) {
        let (out, err) = support::cli(&source, args, 2);
        let text = "[UNKNOWN_METHOD] 2:49: main — Vec has no method 'get_unchecked'";
        assert!(out.contains(text), "{args:?}\n{out}{err}");
    }

    let source = read("get");
    engines::traps(&source);
    for args in engines::ALL {
        let exit = if args[0] == "run" { 1 } else { 102 };
        let (out, err) = support::cli(&source, args, exit);
        assert!(err.contains("out of bounds"), "{args:?}\n{out}{err}");
    }
}

#[test]
fn the_compiler_still_calls_its_own_methods() {
    let sum = "module m
         fn sum(n: u64) -> u64 {
             let mut v: Vec<u64> = Vec.new(); let mut s = 0;
             for i in 0..n { v.push(i * 2); }
             for i in 0..v.len() { s = s +% v.get(i); }
             s
         }";
    engines::agree(
        &format!("{sum} fn main() -> u64 {{ sum(10) + sum(100) }}"),
        9990,
    );
    // Wasm has no `Mem`.
    let live = "fn main() -> u64 uses { Mem } {
        let n = Mem.live_allocs(); sum(10); Mem.live_allocs() - n
    }";
    engines::runs(&format!("{sum} {live}"), engines::ALL, "0");
}

#[test]
fn a_struct_can_have_a_method_with_the_name_of_an_internal_one() {
    engines::agree(
        "module m
         struct S { n: u64 }
         impl S {
             fn get_unchecked(self, i: u64) -> u64 { self.n + i }
             fn set_unchecked(mut self, n: u64) { self.n = n; }
             fn __drop(self) -> u64 { 5 }
             fn __retain(self) -> u64 { 6 }
         }
         fn push_unchecked(n: u64) -> u64 { n * 2 }
         fn main() -> u64 {
             let mut s = new S { n: 1 }; s.set_unchecked(40);
             s.get_unchecked(3) + s.__drop() * 100 + s.__retain() * 1000 + push_unchecked(5) * 10000
         }",
        106543,
    );
}

const ELEMENTS: &str = "struct P { a: u64, b: u64 }
    struct S { a: u64, p: P }
    struct L { l: Vec<u64> }
    struct O { v: Vec<S> }
    enum C { Red, Blue }
    table T { c: u64 }
    impl P { fn inc(mut self, x: u64) -> unit { self.a = x; } fn see(self) -> u64 { self.a } }
    impl S { fn put(mut self, x: u64) -> unit { self.a = x; } }
    fn bump(mut n: u64, x: u64) -> unit { n = x; }
    fn puts(mut s: S, x: u64) -> unit { s.a = x; }
    fn pair(mut t: (u64, u64)) -> unit { t = (7, 7); }
    fn some(mut o: Option<u64>) -> unit { o = Some(7); }
    fn vo() -> Vec<Option<u64>> { [None] }
    fn pushl(mut l: L) -> unit { l.l.push(7); }
    fn red(c: C) -> u64 { match c { C.Red => 1, C.Blue => 7 } }
    fn blue(mut c: C) -> unit { c = C.Blue; }
    fn name(mut s: str) -> unit { s = \"seven77\"; }
    fn add(mut l: Vec<u64>, x: u64) -> unit { l.push(x); }
    fn mk() -> S { new S { a: 1, p: new P { a: 1, b: 1 } } }
    fn vs() -> Vec<S> { [mk()] }
    fn ms() -> Map<u64, S> { let mut m: Map<u64, S> = Map.new(); m.set(1, mk()); m }
    fn mn() -> Map<u64, u64> { let mut m: Map<u64, u64> = Map.new(); m.set(1, 1); m }
    fn ls() -> Vec<L> { [new L { l: [1] }] }
    fn ml() -> Map<u64, L> { let mut m: Map<u64, L> = Map.new(); m.set(1, new L { l: [1] }); m }";

/// A container and a table give a copy of a number or a struct. Every engine lost a change of it.
#[test]
fn a_change_of_a_copy_of_an_element_is_refused() {
    let mut wrong = Vec::new();
    let mut hints = Vec::new();
    let errors = |function: &str| {
        let source = format!("module m\n{ELEMENTS}\n{function}");
        let found = check_module(&parse_module(&source).expect(function)).diagnostics;
        let errors = found.into_iter().filter(|d| d.severity == "ERROR");
        errors.collect::<Vec<_>>()
    };
    // What makes the container, the element, the change of it, and what gives 7 afterwards.
    for (make, element, change, read) in [
        ("vs()", "v[0]", "IT.put(7)", "v[0].a"),
        ("vs()", "v[0]", "puts(mut IT, 7)", "v[0].a"),
        ("vs()", "v[0]", "bump(mut IT.a, 7)", "v[0].a"),
        ("vs()", "v[0]", "IT.p.inc(7)", "v[0].p.a"),
        ("vs()", "v[0]", "bump(mut IT.p.a, 7)", "v[0].p.a"),
        ("vs()", "v.get(0)", "IT.put(7)", "v[0].a"),
        ("vs()", "v.get(0)", "puts(mut IT, 7)", "v[0].a"),
        ("vs()", "v.get(0)", "bump(mut IT.a, 7)", "v[0].a"),
        ("vs()", "v.get(0)", "IT.p.inc(7)", "v[0].p.a"),
        ("ms()", "v[1]", "IT.put(7)", "v[1].a"),
        ("ms()", "v[1]", "puts(mut IT, 7)", "v[1].a"),
        ("ms()", "v[1]", "bump(mut IT.a, 7)", "v[1].a"),
        ("ms()", "v[1]", "IT.p.inc(7)", "v[1].p.a"),
        ("ms()", "v.get(1)", "IT.put(7)", "v[1].a"),
        ("[1]", "v[0]", "bump(mut IT, 7)", "v[0]"),
        ("mn()", "v[1]", "bump(mut IT, 7)", "v[1]"),
        ("mn()", "v.get(1)", "bump(mut IT, 7)", "v[1]"),
        ("[\"a\"]", "v[0]", "name(mut IT)", "v[0].len()"),
        ("[(1, 1)]", "v[0]", "pair(mut IT)", "v[0].1"),
        ("vo()", "v[0]", "some(mut IT)", "v[0].unwrap_or(1)"),
        ("[C.Red]", "v[0]", "blue(mut IT)", "red(v[0])"),
        ("T.insert(1)", "T[v].c", "bump(mut IT, 7)", "T[v].c"),
    ] {
        let of_copy = change.replace("IT", element);
        let function =
            format!("fn f() -> u64 uses {{ T }} {{ let mut v = {make}; {of_copy}; {read} }}");
        let found = errors(&function);
        let hint = found.first().and_then(|d| d.suggestions.first());
        let code = hint.and_then(|hint| hint.split('`').nth(1)).unwrap_or("");
        if found.len() != 1 || found[0].code != "CHANGE_OF_COPY" || !code.contains("..;") {
            wrong.push(format!("{function}: {found:?}"));
        }
        let code = code.replace("..", &change.replace("IT", "element"));
        hints.push((format!("let mut v = {make}; {code} {read}"), 7));
    }
    for function in [
        "fn f(v: Vec<S>) -> unit { v[0].put(7); }",
        "fn f(mut v: Vec<S>) -> unit { v[0].put(7); }",
        "fn f(mut o: O) -> unit { o.v.get(0).put(7); }",
        "fn f(mut v: Vec<Vec<S>>) -> unit { v.get(0).get(0).put(7); }",
        "fn f(m: Map<u64, S>) -> unit { m.get_or(1, mk()).put(7); }",
        // The vector in the element would take the push, but `pushl` could also change a number.
        "fn f(mut v: Vec<L>) -> unit { pushl(mut v[0]); }",
    ] {
        let found = errors(function);
        if found.len() != 1 || found[0].code != "CHANGE_OF_COPY" {
            wrong.push(format!("{function}: {found:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    // What the suggestion says keeps the change.
    let hints: Vec<_> = hints
        .iter()
        .map(|(body, value)| (&body[..], *value))
        .collect();
    engines::runs(
        &engines::all_cases(ELEMENTS, "T", &hints),
        engines::ALL,
        &hints.len().to_string(),
    );
}

#[test]
fn a_mut_vector_row_keeps_replacements_and_in_place_changes() {
    let items = "
        fn reset(mut row: Vec<u64>) -> unit { row = [7, 8]; }
        fn forward(mut row: Vec<u64>) -> unit { reset(mut row); }
        fn append(mut row: Vec<u64>) -> unit { row.push(9); }
        fn next(mut calls: u64) -> u64 { calls = calls + 1; calls }";
    let cases = [
        (
            "let mut v: Vec<Vec<u64>> = [[1]];
             reset(mut v[0]);
             v[0].len() * 100 + v[0].get(0) * 10 + v[0].get(1)",
            278,
        ),
        (
            "let mut v: Vec<Vec<u64>> = [[1], [2], [3]];
             let mut calls = 0;
             forward(mut v[next(mut calls)]);
             calls * 1000 + v[0].get(0) * 100 + v[1].get(0) * 10 + v[2].get(0)",
            1173,
        ),
        (
            "let mut v: Vec<Vec<u64>> = [[1], [2], [3]];
             let mut calls = 0;
             append(mut v[next(mut calls)]);
             calls * 100 + v[1].get(0) * 10 + v[1].get(1)",
            129,
        ),
    ];
    engines::runs(
        &engines::all_cases(items, "", &cases),
        engines::ALL,
        &cases.len().to_string(),
    );
}

#[test]
fn a_read_only_vector_cannot_lend_a_row_for_replacement() {
    engines::refused(
        "module m
         fn reset(mut row: Vec<u64>) -> unit { row = [7]; }
         fn f(v: Vec<Vec<u64>>) -> unit { reset(mut v[0]); }",
        "MVS_IMMUTABLE_BORROW_AS_MUT",
    );
}

#[test]
fn a_change_that_reaches_its_place_is_kept() {
    let cases = [
        // An element that is a container, or that has one.
        (
            "let mut v: Vec<Vec<u64>> = [[1]]; v[0].push(7); v[0].get(1)",
            7,
        ),
        (
            "let mut v: Vec<Vec<u64>> = [[1]]; v.get(0).push(7); v[0].get(1)",
            7,
        ),
        (
            "let mut v: Vec<Vec<u64>> = [[1]]; add(mut v[0], 7); v[0].get(1)",
            7,
        ),
        ("let mut v = ls(); v[0].l.push(7); v[0].l.get(1)", 7),
        ("let mut v = ls(); v.get(0).l.push(7); v[0].l.get(1)", 7),
        ("let mut v = ls(); add(mut v[0].l, 7); v[0].l.get(1)", 7),
        ("let mut m = ml(); m[1].l.push(7); m[1].l.get(1)", 7),
        ("let mut m = ml(); add(mut m[1].l, 7); m[1].l.get(1)", 7),
        (
            "let mut m: Map<u64, Map<u64, u64>> = Map.new(); m.set(1, mn()); m[1].set(1, 7);
             m[1].get(1)",
            7,
        ),
        // A method that only reads.
        ("let v = vs(); v[0].p.see() + v.get(0).p.see()", 2),
        ("let m = ms(); m[1].p.see() + m.get(1).p.see()", 2),
        // A variable, its fields and a tuple.
        ("let mut s = mk(); s.put(5); s.p.inc(7); s.a + s.p.a", 12),
        (
            "let mut s = mk(); puts(mut s, 5); bump(mut s.p.a, 7); s.a + s.p.a",
            12,
        ),
        (
            "let mut t = (mk(), 2); t.0.put(5); t.0.p.inc(7); t.0.a + t.0.p.a",
            12,
        ),
        (
            "let mut t = (mk(), 2); bump(mut t.0.a, 5); bump(mut t.1, 7); t.0.a + t.1",
            12,
        ),
        // A row of a table.
        ("let k = T.insert(1); T[k].c = 5; T[k].c += 2; T[k].c", 7),
    ];
    engines::runs(
        &engines::all_cases(ELEMENTS, "T", &cases),
        engines::ALL,
        &cases.len().to_string(),
    );
}

#[test]
fn replacing_a_vector_row_releases_only_its_own_share() {
    engines::runs(
        "module m
         fn reset(mut row: Vec<u64>) -> u64 { row = [7]; 3 }
         fn work() -> u64 {
             let mut v: Vec<Vec<u64>> = [[1]];
             let previous = v[0];
             let n = reset(mut v[0]);
             reset(mut v[0]);
             previous.get(0) * 100 + n * 10 + v[0].get(0)
         }
         fn main() -> u64 uses { Mem } {
             let live = Mem.live_allocs();
             let freed = Mem.freed_allocs();
             let result = work();
             if Mem.live_allocs() != live || Mem.freed_allocs() - freed != 4 { return 0; }
             result
         }",
        engines::ALL,
        "137",
    );
}

#[test]
fn replacing_a_row_through_a_copy_is_still_refused() {
    for arg in ["v.get(0)", "m[0]"] {
        engines::refused(
            &format!(
                "module m
             fn reset(mut row: Vec<u64>) {{ row = [7]; }}
             fn f(mut v: Vec<Vec<u64>>, mut m: Map<u64, Vec<u64>>) {{ reset(mut {arg}); }}"
            ),
            "CHANGE_OF_COPY",
        );
    }
}

#[test]
fn a_row_stays_with_the_vector_read_before_later_arguments() {
    engines::runs(
        "module m
         fn reset(mut row: Vec<u64>, x: u64) -> u64 { let was = row.get(0); row = [x]; was * 10 + row.get(0) }
         fn replace(mut a: Vec<Vec<u64>>) -> u64 { a = [[3]]; 7 }
         fn main() -> u64 {
             let mut v: Vec<Vec<u64>> = [[1]];
             let rows = reset(mut v[0], replace(mut v));
             rows * 10 + v[0].get(0)
         }",
        engines::ALL,
        "173",
    );
}

#[test]
fn scalar_vector_reads_cannot_be_passed_as_mutable_places() {
    for arg in ["a[0]", "a.get(0)"] {
        let source = format!(
            "module m
             fn set(mut x: u64) -> unit {{ x = 7; }}
             fn f() -> unit {{ let mut a = [1]; set(mut {arg}); }}"
        );
        let result = check_module(&parse_module(&source).unwrap());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "CHANGE_OF_COPY"),
            "{arg}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn assertions_and_console_output_only_read_their_arguments() {
    for (call, value) in [
        ("assert_eq(v, v)", "[1]"),
        ("assert_eq(v, v)", "Some(1)"),
        ("Console.print(v)", "[1]"),
    ] {
        for mode in ["", "take ", "mut "] {
            let compares_containers = call.starts_with("assert_eq") && value == "[1]";
            let call = call.replacen('v', &format!("{mode}v"), 1);
            let source = format!(
                "module m\nfn f() -> unit uses {{ Console }} {{ let v = {value}; {call}; }}"
            );
            let result = check_module(&parse_module(&source).unwrap());
            if mode.is_empty() && compares_containers {
                let codes: Vec<_> = result.diagnostics.iter().map(|d| &d.code).collect();
                assert_eq!(codes, ["CONTAINER_EQUALITY"], "{call}");
            } else if mode.is_empty() {
                assert!(!result.has_errors(), "{call}: {:?}", result.diagnostics);
            } else {
                assert!(
                    result
                        .diagnostics
                        .iter()
                        .any(|d| d.code == "INVALID_ARGUMENT_MODE"),
                    "{call}: {:?}",
                    result.diagnostics
                );
            }
        }
    }
}
