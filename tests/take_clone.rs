//! `let w = take v;` moves a container, and `v.clone()` copies it.
use crate::{engines, support};

#[test]
fn take_gives_the_container_a_new_owner() {
    engines::agree_all(
        "struct P { v: Vec<u64> }
         fn last(take v: Vec<u64>) -> u64 { let w = take v; w[w.len() - 1] }",
        "",
        &[
            ("let v = [1]; let mut w = take v; w.push(2); w.len()", 2),
            (
                "let v = [1]; let mut w: Vec<u64> = []; w = take v; w.push(2); w.len()",
                2,
            ),
            ("let mut v = [1]; v = take v; v.len()", 1),
            // A variable can get a new value after its move.
            (
                "let mut v = [1]; let w = take v; v = [5, 6]; v.len() * 10 + w.len()",
                21,
            ),
            (
                "let mut i = 0; let mut s = 0; while i < 3 { let v = [i]; let w = take v; s += w[0]; i += 1; } s",
                3,
            ),
            (
                "let m = Map<u64, u64>.new(); let mut w = take m; w[1] = 2; w.get_or(1, 0)",
                2,
            ),
            (
                "let mut s = StrBuf.new(); s.push_str(\"ab\"); let mut w = take s; w.push_byte(99); w.len()",
                3,
            ),
            ("let p = new P { v: [1, 2] }; let q = take p; q.v.len()", 2),
            ("last(take [3, 4])", 4),
        ],
    );
}

#[test]
fn a_new_name_for_a_borrowed_value_only_borrows_it() {
    let items = "struct C { v: Vec<u64> }
        fn rows() -> Map<u64, Vec<u64>> {
            let mut m = Map<u64, Vec<u64>>.new(); m[1] = [5]; m
        }";
    let list = "let mut g = [[5]];";
    let map = "let mut m = rows();";
    for (body, code) in [
        ("let y = g[0]; let mut y = y; y.push(1);", "CONTAINER_ALIAS"),
        ("let y = g[0]; let mut y = (y);", "CONTAINER_ALIAS"),
        (
            "let y = g[0]; let y = y; let y = y; let mut y = y;",
            "CONTAINER_ALIAS",
        ),
        (
            "for i in 0..2 { let y = g[0]; let mut y = y; y.push(1); }",
            "CONTAINER_ALIAS",
        ),
        (
            "for y in g { let y = y.clone(); let y = g[0]; let mut y = y; }",
            "CONTAINER_ALIAS",
        ),
        (
            "let y = if true { g[0] } else { g[0] }; let mut y = y;",
            "CONTAINER_ALIAS",
        ),
        (
            "let t = [([5], 1)]; let (y, n) = t[0]; let mut y = y;",
            "CONTAINER_ALIAS",
        ),
        (
            "let o = Some([5]); match o { Some(y) => if true { let mut y = y; 1 } else { 0 }, None => 0 };",
            "CONTAINER_ALIAS",
        ),
        (
            "let y = match g.len() { 1 => g[0], _ => g[0] }; let mut y = y;",
            "CONTAINER_ALIAS",
        ),
        ("let y = m[1]; let mut y = y;", "CONTAINER_ALIAS"),
        (
            "let y = m.get_or(1, [1]); let mut y = y;",
            "CONTAINER_ALIAS",
        ),
        (
            "let b = [StrBuf.new()]; let y = b[0]; let mut y = y;",
            "CONTAINER_ALIAS",
        ),
        (
            "let b: Vec<Vec<u8>> = [[5]]; let y = b[0]; let mut y = y;",
            "CONTAINER_ALIAS",
        ),
        // The name still borrows when it goes to another place.
        (
            "let y = g[0]; let y = y; let c = new C { v: y };",
            "MVS_MOVE_FROM_BORROW",
        ),
        (
            "let y = g[0]; let y = y; let h = [y];",
            "MVS_MOVE_FROM_BORROW",
        ),
        (
            "let y = g[0]; let y = y; let z = take y;",
            "MVS_MOVE_FROM_BORROW",
        ),
        // A part of a struct or tuple gets no second name at all.
        (
            "let c = new C { v: [5] }; let y = c.v; let mut y = y;",
            "DROP_ALIAS",
        ),
        (
            "let t = ([5], 1); let y = t.0; let mut y = y;",
            "DROP_ALIAS",
        ),
        (
            "let c = [new C { v: [5] }]; let y = c[0]; let mut y = y;",
            "DROP_ALIAS",
        ),
    ] {
        let source = format!("module m\n{items}\nfn main() -> u64 {{ {list} {map} {body} 1 }}");
        engines::refused(&source, code);
    }
    engines::agree_all(
        items,
        "",
        &[
            (
                "let y = [5]; let y = y; let mut y = y; y.push(1); y.len()",
                2,
            ),
            (
                "let mut y = [5]; y = [6, 7]; let mut y = y; y.push(1); y.len()",
                3,
            ),
            (&format!("{list} let y = g[0]; let y = y; y.len()"), 1),
            (
                &format!("{list} let y = g[0]; let mut y = y.clone(); y.push(1); g[0].len()"),
                1,
            ),
        ],
    );
}

#[test]
fn an_immutable_name_does_not_change_at_any_depth() {
    let items = "struct B { v: Vec<Vec<u64>> }
        struct C { v: Vec<u64> }
        struct L<T> { items: Vec<T> }
        impl L<Vec<u64>> { fn grow(mut self) { self.items[0].push(1); } }
        fn add(mut v: Vec<u64>) { v.push(7); }
        fn rows() -> Map<u64, Vec<u64>> {
            let mut m = Map<u64, Vec<u64>>.new(); m[1] = [5]; m
        }";
    let list = "g = [[5]];";
    let deep = "g = [[[5]]];";
    let map = "m = rows();";
    // The same change is allowed when the name is `mut`.
    let cases = [
        (list, "g[0].push(1);", "g[0].len()", 2),
        (list, "(g[0]).push(1);", "g[0].len()", 2),
        (list, "g[0].pop();", "g[0].len()", 0),
        (list, "g[0][0] = 1;", "g[0][0]", 1),
        (list, "g[0][0] += 1;", "g[0][0]", 6),
        (list, "add(mut g[0]);", "g[0].len()", 2),
        (list, "if true { g[0].push(1); }", "g[0].len()", 2),
        (list, "let f = || g[0].push(1); f();", "g[0].len()", 2),
        (deep, "g[0][0].push(1);", "g[0][0].len()", 2),
        (map, "m[1].push(1);", "m[1].len()", 2),
        (map, "m[1][0] = 1;", "m[1][0]", 1),
        (
            "s = new B { v: [[5]] };",
            "s.v[0].push(1);",
            "s.v[0].len()",
            2,
        ),
        ("s = new B { v: [[5]] };", "s.v[0][0] = 9;", "s.v[0][0]", 9),
        (
            "g = [new C { v: [5] }];",
            "g[0].v.push(1);",
            "g[0].v.len()",
            2,
        ),
        ("t = ([[5]], 1);", "t.0[0].push(1);", "t.0[0].len()", 2),
        (
            "b = new L<Vec<u64>> { items: [[5]] };",
            "b.grow();",
            "b.items[0].len()",
            2,
        ),
    ];
    let refused = |body: &str| {
        let source = format!("module m\n{items}\nfn main() -> u64 {{ {body} 1 }}");
        engines::refused(&source, "IMMUTABLE_MUTATION")
    };
    let mut allowed = Vec::new();
    for (value, change, read, result) in cases {
        let out = refused(&format!("let {value} {change}"));
        assert_eq!(out.matches('✗').count(), 1, "{out}");
        allowed.push((format!("let mut {value} {change} {read}"), result));
    }
    let allowed: Vec<_> = allowed.iter().map(|(b, n)| (b.as_str(), *n)).collect();
    engines::agree_all(items, "", &allowed);
    let out = refused("let g = [[5]]; g[0].push(1);");
    assert!(out.contains("declare `let mut g = ...;`"), "{out}");
    // A name for a part of something else cannot be `mut`, so the advice is another one.
    for body in [
        "let mut g = [[[5]]]; let r = g[0]; r[0].push(1);",
        "let mut g = [[[5]]]; for r in g { r[0].push(1); }",
        "let o = Some([[5]]); match o { Some(r) => r[0].push(1), None => () };",
    ] {
        let out = refused(body);
        assert!(out.contains("cannot change what `r` only borrows"), "{out}");
        assert!(out.contains("change it where `r` is from"), "{out}");
        assert!(!out.contains("auto_patch"), "{out}");
    }
    let source = "module m
        struct L<T> { items: Vec<T> }
        impl L<Vec<u64>> { fn f(self) { self.items[0].push(1); } }";
    let out = engines::refused(source, "MVS_IMMUTABLE_BORROW_AS_MUT");
    assert_eq!(out.matches('✗').count(), 1, "{out}");
}

#[test]
fn a_mutable_name_shares_no_container_with_an_element() {
    let items = "struct B { v: Vec<u64> }
        struct L<T> { items: Vec<T> }
        impl L<Vec<u64>> { fn f(self) -> u64 { let mut v = self.items[0]; v.push(1); 1 } }";
    let refused = |items: &str, body: &str, words: &str| {
        let source = format!("module m\n{items}\nfn main() -> u64 {{ {body} }}");
        let out = engines::refused(&source, "CONTAINER_ALIAS");
        assert!(out.contains(words), "{source}\n{out}");
    };
    refused(items, "1", "`self.items[0].clone()`");
    let table = "table T { v: Vec<u64> }
        fn f() uses { T } { T.insert([5]); let mut v = T[0].v; v.push(1); }";
    refused(table, "1", "`T[0].v.clone()`");
    let map = "let mut m = Map<u64, Vec<u64>>.new(); m[1] = [5];";
    let list = "let mut g = [[5]];";
    let structs = "let mut g = [new B { v: [5] }];";
    let clone = "copy it with `";
    let in_place = "change it where it is";
    for (before, code, words) in [
        (map, "let mut v = m[1]; v.push(1);", "`m[1].clone()`"),
        (map, "if true { let mut v = m[1]; v.push(1); }", clone),
        (map, "for i in 0..2 { let mut v = m[1]; v.push(i); }", clone),
        (
            map,
            "while true { let mut v = m[1]; v.push(1); break; }",
            clone,
        ),
        (map, "let mut a = m.values(); a[0].push(1);", in_place),
        (list, "let mut v = g[0]; v.push(1);", "`g[0].clone()`"),
        (list, "let mut v = (g[0]); v.push(1);", clone),
        (list, "let mut v = if true { g[0] } else { [1] };", clone),
        (
            list,
            "let mut v = match g.len() { 1 => g[0], _ => [1] };",
            clone,
        ),
        (
            list,
            "let mut v: Vec<u64> = []; v = g[0]; v.push(1);",
            clone,
        ),
        (
            "let mut g = [[[5]]];",
            "let mut v = g[0][0]; v.push(1);",
            "`g[0][0].clone()`",
        ),
        ("let mut g = [[[5]]];", "let mut v = g[0];", in_place),
        ("let g = [StrBuf.new()];", "let mut b = g[0];", clone),
        (structs, "let mut b = g[0]; b.v.push(1);", in_place),
        ("let g = [([5], 1)];", "let mut t = g[0];", "`g[0]`"),
        ("let g = [Some([5])];", "let mut o = g[0];", "`g[0]`"),
        (
            "let b = new L<Vec<u64>> { items: [[5]] };",
            "let mut v = b.items[0];",
            "`b.items[0].clone()`",
        ),
    ] {
        let items = "struct B { v: Vec<u64> } struct L<T> { items: Vec<T> }";
        refused(items, &format!("{before} {code} 1"), words);
    }
    // A name that cannot change reads what the element is then, and keeps one that is replaced.
    engines::agree_all(
        "struct C { n: u64 } fn add(mut v: Vec<u64>) { v.push(7); }",
        "",
        &[
            (&format!("{map} let v = m[1]; m[1].push(3); v.len()"), 2),
            (&format!("{map} let v = m[1]; m[1] = [1, 2, 3]; v.len()"), 1),
            (&format!("{map} let v = m[1]; m.remove(1); v.len()"), 1),
            (&format!("{list} let v = g[0]; add(mut g[0]); v.len()"), 2),
            (&format!("{list} let v = g[0]; g[0] = [1, 2]; v.len()"), 1),
            (
                &format!("{map} let mut v = m[1].clone(); v.push(1); m[1].len()"),
                1,
            ),
            (
                "let mut g = [new C { n: 5 }]; let mut c = g[0]; c.n = 1; g[0].n",
                5,
            ),
            (
                "let mut m = Map<u64, u64>.new(); m[1] = 5; let mut a = m.values(); a.push(1); m.len()",
                1,
            ),
        ],
    );
    let copied = "module m
fn kept(g: Vec<Vec<u64>>) -> u64 requires { g.len() > 0 } ensures |r| { r == g.len() } {
    let mut v = g[0].clone();
    v.push(1);
    g.len()
}
fn main() -> u64 { kept([[1, 2]]) }";
    let (out, _) = support::cli(copied, &["check"], 0);
    assert!(out.contains("Proven (SMT_T1)  kept"), "{out}");
    let wrong = copied.replace("r == g.len()", "r == g.len() + 1");
    let (out, _) = support::cli(&wrong, &["check"], 2);
    assert!(out.contains("Proof Failed"), "{out}");
}

/// `let v = v;` hides the old `v` only up to the end of its block.
#[test]
fn a_name_in_an_inner_block_is_no_second_name_for_the_outer_container() {
    for body in [
        "let v = [1]; if true { let mut v = v; v.push(2); } v.len()",
        "let v = [1]; if true { let v = v; } v.len()",
        "let v = [1]; for i in 0..2 { let mut v = v; v.push(2); } v.len()",
        "let v = [1]; let n = if true { let mut v = v; v.push(2); 1 } else { 0 }; v.len() + n",
        "let mut m = Map<u64, u64>.new(); if true { let mut m = m; m[1] = 2; } m.len()",
        "let mut b = StrBuf.new(); if true { let mut b = b; b.push_byte(65); } b.len()",
    ] {
        let source = format!("module m\nfn main() -> u64 {{ {body} }}");
        let out = engines::refused(&source, "CONTAINER_ALIAS");
        assert!(out.contains(".clone()") && out.contains("`take "), "{out}");
    }
    for function in [
        "fn f(take v: Vec<u64>) -> u64 { if true { let mut v = v; v.push(2); } v.len() }",
        // The caller has the old name.
        "fn f(mut v: Vec<u64>) -> u64 { let mut v = v; v.push(2); v.len() }",
    ] {
        engines::refused(&format!("module m\n{function}"), "CONTAINER_ALIAS");
    }
    engines::agree_all(
        "fn f(take v: Vec<u64>) -> u64 { let mut v = v; v.push(2); v.len() }",
        "",
        &[
            ("let v = [1]; let mut v = v; v.push(2); v.len()", 2),
            (
                "let mut n = 0; if true { let v = [1]; let mut v = v; v.push(2); n = v.len(); } n",
                2,
            ),
            (
                "let v = [1]; if true { let mut v = v.clone(); v.push(2); } v.len()",
                1,
            ),
            (
                "let v = [1]; let mut n = 0; if true { let mut v = take v; v.push(2); n = v.len(); } n",
                2,
            ),
            ("f(take [1])", 2),
        ],
    );
    let copied = "module m
fn kept(v: Vec<u64>) -> u64 ensures |r| { r == v.len() } {
    let w = v.clone();
    if true { let mut w = w.clone(); w.push(1); }
    w.len()
}
fn main() -> u64 { kept([1, 2]) }";
    let (out, _) = support::cli(copied, &["check"], 0);
    assert!(out.contains("Proven (SMT_T1)  kept"), "{out}");
    let wrong = copied.replace("r == v.len()", "r == v.len() + 1");
    let (out, _) = support::cli(&wrong, &["check"], 2);
    assert!(out.contains("Proof Failed"), "{out}");
}

#[test]
fn a_moved_or_borrowed_container_is_refused() {
    for (items, body, code, words) in [
        (
            "",
            "let v = [1]; let w = take v; v.len()",
            "AFFINE_USE_AFTER_MOVE",
            "'v'",
        ),
        (
            "",
            "let v = [1]; if v.len() == 1 { let w = take v; } v.len()",
            "AFFINE_USE_AFTER_MOVE",
            "'v'",
        ),
        (
            "",
            "let v = [1]; let mut i = 0; while i < 2 { let w = take v; i += 1; } 0",
            "AFFINE_USE_AFTER_MOVE",
            "inside loop",
        ),
        (
            "",
            "let v = [[1]]; let e = v[0]; let w = take v; e.len()",
            "AFFINE_USE_AFTER_MOVE",
            "'e'",
        ),
        (
            "",
            "let v = [[1]]; let w = take v[0]; 0",
            "MVS_MOVE_FROM_BORROW",
            "container element",
        ),
        (
            "struct P { v: Vec<u64> }",
            "let p = new P { v: [1] }; let w = take p.v; 0",
            "DROP_ALIAS",
            "owned field",
        ),
        (
            "fn f(v: Vec<u64>) -> u64 { let w = take v; 0 }",
            "f([1])",
            "MVS_MOVE_FROM_BORROW",
            "borrowed value 'v'",
        ),
    ] {
        let source = format!("module m\n{items}\nfn main() -> u64 {{ {body} }}");
        engines::no_check(&source, code, words);
    }
    for value in ["[1]", "1 + 2", "f()"] {
        let source = format!("module m\nfn main() -> u64 {{ let w = take {value}; 0 }}");
        let error = axiom::parser::parse_module(&source).unwrap_err().message;
        assert!(
            error.contains("`take` moves the value of a variable"),
            "{error}"
        );
    }
}

#[test]
fn a_clone_shares_nothing_with_its_source() {
    engines::agree_all(
        "struct P { a: u64, s: str }
         struct H { v: Vec<u64> }
         enum E { A { n: u64 }, B }
         struct Mine { a: u64 }
         impl Mine { fn clone(self) -> Mine { new Mine { a: self.a + 1 } } }
         type Small = u64 where self < 10;
         fn twice<T>(v: Vec<T>) -> u64 { let mut w = v.clone(); w.push(v[0]); w.len() * 10 + v.len() }
         fn made() -> Vec<u64> { [7, 8] }",
        "",
        &[
            ("let v = [1]; let mut w = v.clone(); w.push(2); v.len() * 10 + w.len()", 12),
            ("let mut v = [1]; let w = v.clone(); v[0] = 5; v[0] * 10 + w[0]", 51),
            ("let v: Vec<u8> = [1, 2]; let mut w = v.clone(); w.push(9); v.len() * 10 + w.len()", 23),
            ("let v = [1.5]; let mut w = v.clone(); w.push(9.0); v.len() * 10 + w.len()", 12),
            ("let v = [true, false]; let w = v.clone(); if w[0] && !w[1] { 1 } else { 0 }", 1),
            ("let v: Vec<i64> = [-1]; let w = v.clone(); if w[0] == -1 { 1 } else { 0 }", 1),
            ("let v = [\"a\"]; let mut w = v.clone(); w.push(\"b\"); v.len() * 10 + w.len()", 12),
            ("let v = [new P { a: 4, s: \"x\" }]; let w = v.clone(); w[0].a", 4),
            ("let v = [new E.A { n: 3 }, E.B]; v.clone().len()", 2),
            ("let h = new H { v: [1] }; let mut w = h.v.clone(); w.push(2); h.v.len() * 10 + w.len()", 12),
            ("let v: Vec<Small> = [1, 9]; let w = v.clone(); w[1]", 9),
            ("twice([1, 2]) + twice([\"a\"])", 53),
            ("made().clone()[1]", 8),
            ("let mut m = Map<u64, u64>.new(); m[1] = 5; let mut w = m.clone(); w[1] = 2; m.get_or(1, 0) * 10 + w.get_or(1, 0)", 52),
            ("let mut m = Map<str, u64>.new(); m[\"a\"] = 5; let mut w = m.clone(); w[\"a\"] = 2; m.get_or(\"a\", 0) * 10 + w.get_or(\"a\", 0)", 52),
            ("let mut m = Map<u64, u64>.new(); m[9] = 1; m[2] = 1; m.remove(9); m[9] = 1; let k = m.clone().keys(); k[0] * 10 + k[1]", 29),
            ("let mut s = StrBuf.new(); s.push_byte(0); s.push_str(\"é\"); let mut w = s.clone(); w.push_str(\"c\"); s.len() * 10 + w.len()", 34),
            // A method of the program with this name stays what it is.
            ("new Mine { a: 1 }.clone().a", 2),
        ],
    );
}

#[test]
fn a_vector_of_f32_has_a_clone() {
    // Wasm has no such vector.
    let source = "module m fn main() -> u64 { let v: Vec<f32> = [1.5]; let mut w = v.clone(); w.push(9.0); v.len() * 10 + w.len() }";
    engines::runs(source, engines::ENGINES, "12");
}

#[test]
fn a_container_of_owners_has_no_clone() {
    for (items, body) in [
        ("", "let v = [[1]]; let w = v.clone(); 0"),
        ("", "let m = Map<u64, Vec<u64>>.new(); let w = m.clone(); 0"),
        (
            "struct H { v: Vec<u64> }",
            "let v = [new H { v: [1] }]; let w = v.clone(); 0",
        ),
        (
            "struct R { n: u64 } impl Drop for R { fn drop(self) { } }",
            "let v = [new R { n: 1 }]; let w = v.clone(); 0",
        ),
    ] {
        let source = format!("module m\n{items}\nfn main() -> u64 {{ {body} }}");
        support::cli(&source, &["check"], 2)
            .0
            .contains("[CLONE_OWNED_ELEMENT]")
            .then_some(())
            .expect(&source);
    }
}

#[test]
fn proofs_follow_a_move_and_the_length_of_a_clone() {
    let take = "fn f(take v: Vec<u64>) -> Vec<u64> ensures |r| { POST } { let mut w = take v; w.push(1); w }";
    let clone = "fn f(v: Vec<u64>) -> Vec<u64> ensures |r| { POST } { v.clone() }";
    for (function, post, holds) in [
        (take, "r.len() == old(v.len()) + 1", true),
        (take, "r.len() == old(v.len())", false),
        (take, "r.len() == old(v.len()) + 1, 1 == 0", false),
        (clone, "r.len() == v.len()", true),
        (clone, "r.len() == v.len() + 1", false),
        (clone, "1 == 0", false),
    ] {
        let source = format!(
            "module m\n{}\nfn main() -> u64 {{ 0 }}",
            function.replace("POST", post)
        );
        let (report, _) = support::cli(&source, &["check"], if holds { 0 } else { 2 });
        let verdict = if holds {
            "Proven (SMT_T1)  f#"
        } else {
            "Proof Failed (SMT_T1)  f#"
        };
        assert!(report.contains(verdict), "{source}\n{report}");
    }
    // The copy keeps the condition of its elements.
    let source = "module m
        type Small = u64 where self < 10;
        fn main() -> u64 { let v: Vec<Small> = [1]; let mut w = v.clone(); w.push(30); w.len() }";
    support::cli(source, &["check"], 2);
}

#[test]
fn the_formatter_keeps_take() {
    let source = "module m\nfn main() -> u64 {\n    let v = [1];\n    let mut w: Vec<u64> = [];\n    w = take v;\n    let x = take w;\n    x.len()\n}\n";
    let module = axiom::parser::parse_module(source).unwrap();
    let text = axiom::fmt::format_module(&module);
    assert!(
        text.contains("w = take v;") && text.contains("let x = take w;"),
        "{text}"
    );
}
