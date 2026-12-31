//! A Wasm program gives back the memory that it drops, and doing so changes no result.
#[path = "support/engines.rs"]
mod engines;
mod support;

use engines::{agree, runs, wasm};

/// A function, its argument, and the value that the interpreter gives for the call.
type Call = (&'static str, u64, u64);

const SETUP: &str = "
const assert = require('node:assert/strict');
const instance = (more) => new WebAssembly.Instance(wasm, { env: { ...env, ...more } }).exports;
const size = (of) => of.memory.buffer.byteLength;
";

fn with_main(program: &str, body: &str) -> String {
    format!("{program}\nfn main() -> u64 uses {{ Console }} {{ {body} }}")
}

fn interpreted(program: &str, calls: &[Call]) {
    for (name, argument, value) in calls {
        let source = with_main(program, &format!("{name}({argument})"));
        runs(&source, &[&["run"]], &value.to_string());
    }
}

/// `interpreted`, and every engine gives the sum of the values.
fn on_every_engine(program: &str, calls: &[Call]) {
    interpreted(program, calls);
    let body: Vec<_> = calls.iter().map(|c| format!("{}({})", c.0, c.1)).collect();
    let sum = calls.iter().map(|c| c.2).sum();
    agree(&with_main(program, &body.join(" + ")), sum);
}

/// On an instance of its own, each call gives its value `times` times, and takes no more memory
/// after the first `warm` times.
fn steady(program: &str, calls: &[Call], warm: u64, times: u64) {
    let rows: String = calls
        .iter()
        .map(|(name, argument, value)| format!("['{name}', {argument}n, {value}n],"))
        .collect();
    let script = "
        for (const [name, argument, value] of rows) {
            const own = instance();
            let after;
            for (let i = 1; i <= times; i++) {
                assert.equal(own[name](argument), value, name);
                if (i === warm) after = size(own);
            }
            assert.equal(size(own), after, `memory of ${name}`);
        }";
    wasm(
        program,
        &format!("{SETUP} const rows = [{rows}], warm = {warm}, times = {times}; {script}"),
    );
}

/// One call with the large argument takes no more memory than one with the small argument.
fn one_call(program: &str, calls: &[(Call, Call)]) {
    let mut rows = String::new();
    for &(small, large) in calls {
        interpreted(program, &[small, large]);
        let (name, few, first) = small;
        let (_, many, second) = large;
        rows += &format!("['{name}', {few}n, {first}n, {many}n, {second}n],");
    }
    let script = "
        for (const [name, few, first, many, second] of rows) {
            const own = instance();
            assert.equal(own[name](few), first, name);
            const after = size(own);
            assert.equal(own[name](many), second, name);
            assert.equal(size(own), after, `memory of ${name}`);
        }";
    wasm(program, &format!("{SETUP} const rows = [{rows}]; {script}"));
}

#[test]
fn calls_from_the_host_give_their_memory_back() {
    let program = r#"module calls
        struct P { a: u64, b: u64 }
        fn make(i: u64) -> P { new P { a: i, b: 2 } }
        fn bump(mut x: u64) { x += 1; }
        fn vectors(n: u64) -> u64 {
            let mut v = Vec.new(); for i in 0..200 { v.push(i * 2); } v.len() + v.get(n)
        }
        fn texts(n: u64) -> u64 {
            let t = Str.concat("abcdefgh", "ijkl"); let u = Str.concat(t, t);
            Str.len(u) + Str.byte_at(u, n)
        }
        fn structs(n: u64) -> u64 {
            let p = make(n); let mut k = p.a; bump(mut k); let q = make(k);
            p.a + q.a * 100 + q.b * 10000
        }
        fn arenas(n: u64) -> u64 {
            let mut s: u64 = 0;
            arena { let mut w = Vec.new(); for i in 0..100 { w.push(i + n); } s = w.wrapping_sum(); }
            s
        }
        fn maps(n: u64) -> u64 {
            let mut m = Map.new(); for i in 0..50 { m.set(i, i + n); }
            let mut s: Map<str, u64> = StrMap.new();
            s.set("alpha", n); s.set(Str.concat("be", "ta"), 2);
            let ks = m.keys();
            m.len() + m.get(7) + ks.len() + s.get("beta") + s.get("alpha")
        }
        fn buffers(n: u64) -> u64 {
            let mut b = StrBuf.new(); for i in 0..40 { b.push_u64(i + n); }
            let t = b.as_str(); Str.len(t) + Str.byte_at(t, n)
        }"#;
    let calls = [
        ("vectors", 3, 206),
        ("texts", 3, 124),
        ("structs", 3, 20403),
        ("arenas", 3, 5250),
        ("maps", 3, 115),
        ("buffers", 3, 127),
    ];
    on_every_engine(program, &calls);
    steady(program, &calls, 1000, 100_000);
}

#[test]
fn a_loop_in_one_call_reuses_what_each_turn_drops() {
    let program = "module loops
        struct P { a: u64, b: u64 }
        fn make(i: u64) -> P { new P { a: i, b: 2 } }
        fn bump(mut x: u64) { x += 1; }
        fn vecs(n: u64) -> u64 {
            let mut s: u64 = 0;
            for i in 0..n { let mut v = Vec.new(); v.push(i); s += v.get(0); }
            s
        }
        fn structs(n: u64) -> u64 {
            let mut s: u64 = 0; for i in 0..n { let p = make(i); s += p.a + p.b; } s
        }
        fn muts(n: u64) -> u64 {
            let mut s: u64 = 0; for i in 0..n { let mut t: u64 = i; bump(mut t); s += t; } s
        }
        fn arenas(n: u64) -> u64 {
            let mut s: u64 = 0;
            for i in 0..n { arena { let mut v = Vec.new(); v.push(i); s += v.get(0); } }
            s
        }
        fn shares(n: u64) -> u64 {
            let mut s: u64 = 0;
            for i in 0..n {
                let mut v = Vec.new(); v.push(i); let w = v;
                v = Vec.new(); v.push(1); s += w.get(0) + v.get(0);
            }
            s
        }
        fn kept(n: u64) -> u64 {
            let mut s: u64 = 0;
            for i in 0..n {
                arena {
                    let mut v = Vec<u64>.new(); v.push(i);
                    let mut m = Map<u64, Vec<u64>>.new(); m.set(0, v);
                    let w = m.get(0); s += w.get(0);
                }
            }
            s
        }";
    one_call(
        program,
        &[
            (("shares", 1000, 500500), ("shares", 100_000, 5000050000)),
            (("kept", 1000, 499500), ("kept", 100_000, 4999950000)),
            (("vecs", 1000, 499500), ("vecs", 100_000, 4999950000)),
            (("structs", 1000, 501500), ("structs", 100_000, 5000150000)),
            (("muts", 1000, 500500), ("muts", 100_000, 5000050000)),
            (("arenas", 1000, 499500), ("arenas", 100_000, 4999950000)),
        ],
    );
}

#[test]
fn a_text_of_a_buffer_that_is_only_read_takes_no_memory() {
    let program = r#"module reads
        fn ends(n: u64) -> u64 {
            let mut b = StrBuf.new(); let mut h: u64 = 0;
            for i in 0..n {
                b.push_str("01234567890123456789012345678901234567890123456789;");
                if Str.ends_with(b.as_str(), ";") { h += 1; }
            }
            h
        }"#;
    interpreted(program, &[("ends", 2000, 2000)]);
    let script = "
        const own = instance();
        assert.equal(own.ends(2000n), 2000n);
        assert.ok(size(own) < 1 << 20, `${size(own)}`);";
    wasm(program, &format!("{SETUP}{script}"));
}

#[test]
fn a_text_made_from_the_text_of_a_buffer_stays_as_it_is() {
    let program = r#"module made
        fn same(s: str, t: str) -> u64 { if Str.eq(s, t) { 1 } else { 0 } }
        fn filled() -> StrBuf { let mut b = StrBuf.new(); b.push_str(" aBc "); b }
        fn spoil(mut b: StrBuf) { b.clear(); b.push_str("zzzzz"); }
        fn replaced(n: u64) -> u64 {
            let mut b = filled();
            let none = Str.replace(b.as_str(), "", "x");
            let long = Str.replace(b.as_str(), "longer than it", "x");
            let missing = Str.replace(b.as_str(), "q", "x");
            let found = Str.replace(b.as_str(), "a", "x");
            spoil(mut b);
            same(none, " aBc ") + same(long, " aBc ") * 10 + same(missing, " aBc ") * 100
                + same(found, " xBc ") * n
        }
        fn others(n: u64) -> u64 {
            let mut b = filled();
            let whole = Str.slice(b.as_str(), 0, 5);
            let joined = Str.concat(b.as_str(), "");
            let trimmed = Str.trim(b.as_str());
            let low = Str.to_lower(b.as_str());
            let up = Str.to_upper(b.as_str());
            let parts = Str.split(b.as_str(), ",");
            spoil(mut b);
            same(whole, " aBc ") + same(joined, " aBc ") * 10 + same(trimmed, "aBc") * 100
                + same(low, " abc ") * n + same(up, " ABC ") * n * 10
                + same(parts.get(0), " aBc ") * n * 100
        }"#;
    let calls = [("replaced", 1000, 1111), ("others", 1000, 111111)];
    on_every_engine(program, &calls);
    steady(program, &calls, 100, 1000);
}

#[test]
fn small_texts_take_the_memory_of_a_dropped_vector() {
    let program = r#"module reuse
        fn big(n: u64) -> u64 {
            let mut t: u64 = 0;
            if n > 0 { let mut v = Vec.new(); for i in 0..n { v.push(i); } t = v.len(); }
            t
        }
        fn smalls(n: u64) -> u64 {
            let mut v: Vec<str> = Vec.new();
            for i in 0..n { v.push(Str.concat("abc", "defghijkl")); }
            v.len()
        }
        fn big_then_smalls(n: u64) -> u64 { big(n * 10) + smalls(n) }"#;
    interpreted(program, &[("big_then_smalls", 100_000, 1_100_000)]);
    let script = "
        const grown = (name, argument, value) => {
            const own = instance();
            const before = size(own);
            assert.equal(own[name](argument), value, name);
            return size(own) - before;
        };
        const big = grown('big', 1000000n, 1000000n);
        const small = grown('smalls', 100000n, 100000n);
        const both = grown('big_then_smalls', 100000n, 1100000n);
        assert.ok(Math.min(big, small) > 4 << 20, `${big} and ${small}`);
        assert.ok(both * 4 < (big + small) * 3, `${big} and ${small}, together ${both}`);";
    wasm(program, &format!("{SETUP}{script}"));
}

#[test]
fn a_container_that_grows_in_an_arena_outlives_it() {
    // `junk` takes blocks of the same sizes, so that one that was freed too early is overwritten.
    let program = r#"module grown
        fn junk(n: u64) -> u64 {
            let mut s: u64 = 0;
            for i in 0..20 {
                let mut v = Vec.new(); for j in 0..n { v.push(j + 7); }
                s += v.len() + Str.len(Str.concat("zz", "zzz"))
                    + Str.len(Str.concat("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz", "yyyyy"));
            }
            s
        }
        fn vecs(n: u64) -> u64 {
            let mut v = Vec.new(); let mut s: u64 = 0;
            arena { for i in 0..n { v.push(i * 3); let mut t = Vec.new(); t.push(i); s += t.get(0); } }
            s += junk(n);
            for i in 0..v.len() { s += v.get(i); }
            s
        }
        fn maps(n: u64) -> u64 {
            let mut m = Map.new(); let mut s: u64 = 0;
            arena { for i in 0..n { m.set(i, i * 2); } }
            s += junk(n);
            for i in 0..n { s += m.get(i); }
            s
        }
        fn keys(n: u64) -> u64 {
            let mut m: Map<str, u64> = StrMap.new(); let mut s: u64 = 0;
            arena {
                for i in 0..n {
                    let mut b = StrBuf.new(); b.push_str("key"); b.push_u64(i);
                    m.set(b.as_str(), i + 1);
                }
            }
            s += junk(n);
            for i in 0..n {
                let mut b = StrBuf.new(); b.push_str("key"); b.push_u64(i);
                s += m.get(b.as_str());
            }
            s
        }
        fn bufs(n: u64) -> u64 {
            let mut b = StrBuf.new();
            arena { for i in 0..n { b.push_u64(i); } }
            let s = junk(n); let x = b.as_str();
            s + x.len() + Str.byte_at(x, 150)
        }
        struct P { a: u64, b: u64 }
        fn structs(n: u64) -> u64 {
            let mut m = Map<u64, P>.new(); let mut s: u64 = 0;
            arena { for i in 0..n { m.set(i, new P { a: i, b: i * 3 }); } }
            s += junk(n);
            for i in 0..n { let p = m.get(i); s += p.a + p.b; }
            s
        }
        fn named(n: u64) -> u64 {
            let mut m = Map<str, P>.new(); let mut s: u64 = 0;
            arena {
                for i in 0..n {
                    let mut b = StrBuf.new(); b.push_u64(i);
                    m.set(b.as_str(), new P { a: i, b: i * 3 });
                }
            }
            s += junk(n);
            for i in 0..n {
                let mut b = StrBuf.new(); b.push_u64(i);
                let p = m.get(b.as_str()); s += p.a + p.b;
            }
            s
        }"#;
    let calls = [
        ("vecs", 200, 84660),
        ("maps", 200, 44860),
        ("keys", 60, 4090),
        ("bufs", 100, 3306),
        ("structs", 60, 9340),
        ("named", 60, 9340),
    ];
    on_every_engine(program, &calls);
    steady(program, &calls, 100, 2000);
}

/// `work`, `bad`, `endless` and `say` each hold a struct, and the last three can end early.
const HOSTED: &str = r#"module hosted
    struct P { a: u64, b: u64 }
    fn make(i: u64) -> P { new P { a: i, b: 2 } }
    fn work(n: u64) -> u64 {
        let mut v = Vec.new(); let p = make(n); for i in 0..200 { v.push(i + 7000); }
        let t = Str.concat("abcdefgh", "ijkl");
        v.get(199) + t.len() + p.a + p.b
    }
    fn bad(n: u64) -> u64 {
        let mut v = Vec.new(); let p = make(n); for i in 0..200 { v.push(i); }
        let row = [n]; let same = row;
        arena { let mut w = Vec.new(); w.push(p.a); v.push(w.get(n)); }
        v.len() + same.len() - row.len()
    }
    fn endless(n: u64) -> u64 {
        let p = make(n); let mut v = Vec.new(); v.push(n);
        let r = endless(n + 1);
        r + p.a + v.get(0)
    }
    fn say(n: u64) -> u64 uses { Console } {
        let p = make(n); let t = Str.concat("abcdefgh", "ijkl");
        let mut v = Vec.new(); for i in 0..200 { v.push(n * 1000 + i); }
        let mut s: u64 = 0;
        arena {
            let mut w = Vec.new(); for i in 0..20 { w.push(n + i); }
            Console.print("in");
            s = w.wrapping_sum();
        }
        s + v.wrapping_sum() + Str.byte_at(t, 11) + p.a * 3 + p.b
    }"#;

#[test]
fn a_call_after_a_trap_frees_what_the_trapped_one_left() {
    interpreted(HOSTED, &[("work", 1, 7214), ("bad", 0, 201)]);
    support::cli(&with_main(HOSTED, "bad(3)"), &["run"], 1);
    let script = "
        for (const [name, argument, fault, times] of [
            ['bad', 3n, WebAssembly.RuntimeError, 10000],
            ['endless', 1n, RangeError, 500],
        ]) {
            const own = instance();
            let after;
            for (let i = 1; i <= times; i++) {
                assert.throws(() => own[name](argument), fault);
                assert.equal(own.work(1n), 7214n, name);
                assert.equal(own.bad(0n), 201n, name);
                if (i === 100) after = size(own);
            }
            assert.equal(size(own), after, `memory after ${name}`);
        }";
    wasm(HOSTED, &format!("{SETUP}{script}"));
}

#[test]
fn an_import_that_calls_an_export_leaves_the_outer_call_whole() {
    interpreted(
        HOSTED,
        &[
            ("work", 1, 7214),
            ("say", 1, 220223),
            ("say", 2, 420246),
            ("say", 3, 620269),
            ("say", 4, 820292),
            ("say", 5, 1020315),
        ],
    );
    let script = "
        let hook, depth = 0;
        const hosting = () => instance({ console_str: () => hook() });
        for (const [name, body, expected] of [
            ['calls an export', (own, seen) => seen.push(own.work(1n)), [7214n]],
            ['catches a trap', (own, seen) => {
                try { own.bad(3n); } catch (e) { seen.push(e.constructor.name); }
            }, ['RuntimeError']],
            ['calls its caller', (own, seen) => {
                if (depth === 5) return;
                depth++;
                seen.push(own.say(BigInt(depth)));
                depth--;
            }, [1020315n, 820292n, 620269n, 420246n, 220223n]],
            ['catches a throw through an export', (own, seen) => {
                const outer = hook;
                hook = () => { throw new Error('inner'); };
                try { own.say(1n); } catch (e) { seen.push(e.message); }
                hook = outer;
            }, ['inner']],
        ]) {
            const own = hosting();
            let after;
            for (let i = 1; i <= 10000; i++) {
                const seen = [];
                hook = () => body(own, seen);
                assert.equal(own.say(4n), 820292n, name);
                assert.deepEqual(seen, expected, name);
                if (i === 100) after = size(own);
            }
            assert.equal(size(own), after, `memory when the import ${name}`);
        }";
    wasm(HOSTED, &format!("{SETUP}{script}"));
}

#[test]
fn leaving_an_arena_early_frees_it() {
    let program = "module flow
        fn brk(n: u64) -> u64 {
            let mut kept = Vec.new(); let mut s: u64 = 0;
            for i in 0..n {
                arena {
                    let mut v = Vec.new(); v.push(i); kept.push(v.get(0) * 3);
                    if i == 7 { s += 100; break; }
                    if i % 2 == 0 { continue; }
                    s += v.get(0);
                }
            }
            let mut other = Vec.new(); for i in 0..20 { other.push(999); }
            s + kept.wrapping_sum()
        }
        fn early(k: u64) -> u64 {
            arena {
                let mut v = Vec.new();
                for i in 0..10 {
                    v.push(i);
                    arena {
                        let mut w = Vec.new(); w.push(i);
                        if i == k { return v.len() * 10 + w.get(0); }
                    }
                }
            }
            1
        }
        fn ret(k: u64) -> u64 {
            let mut kept = Vec.new(); kept.push(k);
            let a = early(k);
            let mut other = Vec.new(); for i in 0..20 { other.push(999); }
            a * 100 + kept.get(0)
        }
        fn deep(n: u64) -> u64 {
            let mut t: u64 = 0;
            arena { let mut v = Vec.new(); v.push(n); if n > 0 { t = deep(n - 1); } t += v.get(0); }
            t
        }
        fn repeated(n: u64) -> u64 {
            let mut s: u64 = 0; for i in 0..n { s += brk(20) + ret(5) + deep(10); } s
        }";
    let calls = [("brk", 20, 193), ("ret", 5, 6505), ("deep", 30, 465)];
    on_every_engine(program, &calls);
    steady(program, &calls, 100, 5000);
    one_call(
        program,
        &[(("repeated", 20, 135060), ("repeated", 2000, 13506000))],
    );
}

#[test]
fn structs_and_enums_in_frames_keep_their_values() {
    let program = "module aggs
        struct P { a: u64, b: u64 }
        struct Q { p: P, n: u64, q: P }
        enum E { A { x: u64 }, B { p: P }, C }
        fn swap(n: u64) -> u64 {
            let mut x = new P { a: 1, b: 2 }; let mut y = new P { a: 3, b: 4 };
            for i in 0..n { let t = x; x = y; y = new P { a: t.a + 1, b: t.b }; }
            x.a * 1000 + x.b * 100 + y.a * 10 + y.b
        }
        fn rec(n: u64) -> P {
            if n == 0 { return new P { a: 1, b: 0 }; }
            let r = rec(n - 1); let s = rec(n / 2);
            new P { a: r.a + s.b + 1, b: r.b + s.a % 7 }
        }
        fn returned(n: u64) -> u64 { let r = rec(n); r.a * 1000 + r.b }
        fn nest(n: u64) -> u64 {
            let mut q = new Q { p: new P { a: 1, b: 2 }, n: 0, q: new P { a: 3, b: 4 } };
            for i in 0..n {
                q = new Q { p: q.q, n: q.n + q.p.a, q: new P { a: q.p.b, b: q.p.a + i } };
            }
            q.p.a + q.p.b * 3 + q.n * 5 + q.q.a * 7 + q.q.b * 11
        }
        fn mk(i: u64) -> E {
            if i % 3 == 0 { return new E.A { x: i }; }
            if i % 3 == 1 { return new E.B { p: new P { a: i, b: 2 } }; }
            E.C
        }
        fn ev(e: E) -> u64 {
            match e { E.A as a => a.x, E.B as b => b.p.a * 9 + b.p.b, E.C => 1 }
        }
        fn enums(n: u64) -> u64 {
            let mut s: u64 = 0; let mut last = mk(0);
            for i in 0..n { let e = mk(i); s += ev(last) + ev(e); last = e; }
            s
        }
        fn walk(n: u64, p: P) -> u64 {
            if n == 0 { return p.a + p.b; }
            let q = new P { a: p.b + 1, b: p.a };
            let r = walk(n - 1, q);
            r + q.a % 2 + p.b % 3
        }
        fn deep(n: u64) -> u64 { walk(n, new P { a: 1, b: 2 }) }";
    let calls = [
        ("swap", 7, 6452),
        ("returned", 12, 94037),
        ("nest", 6, 242),
        ("enums", 30, 2939),
        // The stack of Node.js 22 is too small for 3000 calls.
        ("deep", 1000, 2504),
    ];
    on_every_engine(program, &calls);
    steady(program, &calls, 100, 2000);
    one_call(
        program,
        &[
            (("swap", 1000, 506234), ("swap", 100_000, 50501234)),
            (("nest", 1000, 209536822), ("nest", 20_000, 1667141985072)),
            (("enums", 1000, 3325671), ("enums", 20_000, 1333246673)),
        ],
    );
}

#[test]
fn nested_struct_vectors_keep_fields_across_growth_and_replacement() {
    let program = r#"module records
        struct Leaf { label: str, weight: f64, key: u64, active: bool }
        struct Record { head: u64, leaf: Leaf, tail: u64 }
        fn record(i: u64) -> Record {
            let leaf = new Leaf { active: i % 2 == 0, key: 4294967296 + i + 2,
                                  label: "abc", weight: 1.25 };
            new Record { tail: i + 3, leaf: leaf, head: i + 1 }
        }
        fn digits(r: Record) -> u64 {
            let k = r.leaf.key - 4294967296;
            if r.leaf.weight != 1.25 || r.leaf.label != "abc" || r.leaf.active != (k % 2 == 0) {
                return 0;
            }
            r.head * 100 + k * 10 + r.tail
        }
        fn replace(n: u64) -> u64 {
            let mut v = Vec<Record>.with_capacity(1);
            for i in 0..n { v.push(record(i)); }
            let saved = v[0];
            v[0] = new Record { tail: v[0].head, leaf: v[1].leaf, head: v[0].tail };
            v.set(1, record(6));
            digits(saved) * 1000000000 + digits(v[0]) * 1000000
                + digits(v.get(1)) * 1000 + digits(v[n - 1])
        }"#;
    let calls = [("replace", 6, 123_331_789_678)];
    on_every_engine(program, &calls);
    steady(program, &calls, 20, 2000);
}

/// Check values on all engines and page reuse both within and between Wasm calls.
fn owned_elements(program: &str, per_turn: u64) {
    let small = ("turns", 20, 20 * per_turn);
    let large = ("turns", 5000, 5000 * per_turn);
    on_every_engine(program, &[small]);
    one_call(program, &[(small, large)]);
    steady(program, &[small], 20, 500);
}

#[test]
fn struct_vectors_drop_replaced_and_remaining_heap_fields() {
    let program = "module bags
        struct Bag { tag: u64, row: Vec<u64>, tail: u64 }
        fn bag(x: u64) -> Bag { new Bag { row: [x, x + 1], tail: x + 2, tag: x } }
        fn digits(b: Bag) -> u64 { b.tag * 100 + b.row.get(1) * 10 + b.tail }
        fn turns(n: u64) -> u64 {
            let mut s = 0;
            for i in 0..n {
                let mut v = Vec<Bag>.with_capacity(1);
                v.push(bag(i));
                v.push(bag(2));
                v.push(bag(i + 1));
                v.set(0, bag(4));
                v[2] = bag(6);
                s += digits(v[0]) * 1000000 + digits(v.get(1)) * 1000 + digits(v[2]);
            }
            s
        }";
    owned_elements(program, 456_234_678);
}

#[test]
fn nested_vectors_drop_replaced_and_remaining_rows() {
    let program = "module rows
        fn turns(n: u64) -> u64 {
            let mut s = 0;
            for i in 0..n {
                let mut rows: Vec<Vec<u64>> = [[i], [2, 3]];
                rows.push([i + 1]);
                rows[1].push(4);
                rows.set(0, [5, 6]);
                rows[2] = [7];
                s += rows[0].get(1) * 1000 + rows.get(1).get(0) * 100
                    + rows[1].get(2) * 10 + rows[2].get(0);
            }
            s
        }";
    owned_elements(program, 6247);
}

#[test]
fn byte_vectors_that_start_with_the_room_for_words_grow_and_drop() {
    let program = "module bytes
        fn reserved(n: u64) -> u64 {
            let mut s: u64 = 0;
            for r in 0..n {
                let mut b: Vec<u8> = Vec.with_capacity(30);
                for i in 0..100 { b.push(i + r % 100); }
                let mut w = Vec.new(); for i in 0..20 { w.push(999000 + i); }
                s += b.len() + b.get(0) + b.get(29) + b.get(30) + b.get(99) + w.get(19);
            }
            s
        }
        fn filled(n: u64) -> u64 {
            let mut s: u64 = 0;
            for r in 0..n {
                let mut b: Vec<u8> = Vec.new(); for i in 0..20 { b.push(65 + i); }
                let mut c: Vec<u8> = Vec.new(); for i in 0..20 { c.push(48); }
                for i in 0..40 { b.push(i + r % 100); }
                s += b.len() + b.get(0) + b.get(19) + b.get(59) + c.get(19);
            }
            s
        }";
    let calls = [("reserved", 150, 149916250), ("filled", 150, 50575)];
    on_every_engine(program, &calls);
    steady(program, &calls, 100, 1000);
    one_call(
        program,
        &[
            (("reserved", 20, 19986300), ("reserved", 2000, 1998950000)),
            (("filled", 20, 6110), ("filled", 2000, 691000)),
        ],
    );
}

#[test]
fn a_map_keeps_the_order_of_insertion_and_as_str_keeps_its_text() {
    let program = r#"module order
        fn mix(h: u64, x: u64) -> u64 { (h * 31 + x) % 1000000007 }
        fn text(start: u64, s: str) -> u64 {
            let mut h = start;
            for i in 0..Str.len(s) { h = mix(h, Str.byte_at(s, i)); }
            mix(h, 1)
        }
        fn pairs(ks: Vec<u64>, vs: Vec<u64>) -> u64 {
            let mut h: u64 = 7;
            for i in 0..ks.len() { h = mix(mix(h, ks.get(i)), vs.get(i)); }
            h
        }
        fn digits(ks: Vec<u64>, vs: Vec<u64>) -> u64 {
            let mut s: u64 = 0;
            for i in 0..ks.len() { s = s * 100 + ks.get(i) * 10 + vs.get(i); }
            s
        }
        fn overwritten(n: u64) -> u64 {
            let mut m: Map<u64, u64> = Map.new();
            m.set(3, 1); m.set(1, 2); m.set(2, 3); m.set(3, n);
            digits(m.keys(), m.values())
        }
        fn reinserted(n: u64) -> u64 {
            let mut m: Map<u64, u64> = Map.new();
            m.set(3, 1); m.set(1, 2); m.set(2, 3); m.remove(3); m.set(3, n);
            digits(m.keys(), m.values())
        }
        fn churn(n: u64) -> u64 {
            let mut m: Map<u64, u64> = Map.new();
            for i in 0..500 { m.set((i * 7919) % 1009, i); }
            for i in 0..500 { if i % 3 == 0 { m.remove((i * 7919) % 1009); } }
            for i in 0..100 { if i % 2 == 0 { m.set((i * 7919) % 1009, i + n); } }
            let mut h = mix(pairs(m.keys(), m.values()), m.len());
            m.clear();
            h = mix(mix(h, m.len()), m.keys().len());
            for i in 0..40 { m.set(100 - i, i); }
            h = mix(h, pairs(m.keys(), m.values()));
            for r in 0..2000 { m.set(r + 200, r); m.remove(r + 200); }
            mix(mix(h, pairs(m.keys(), m.values())), m.len())
        }
        fn words(n: u64) -> u64 {
            let mut m: Map<str, u64> = StrMap.new();
            let mut b = StrBuf.new();
            for i in 0..60 {
                b.clear(); b.push_str("k"); b.push_u64((i * 37) % 61); m.set(b.as_str(), i);
            }
            for i in 0..60 {
                if i % 4 == 0 {
                    b.clear(); b.push_str("k"); b.push_u64((i * 37) % 61); m.remove(b.as_str());
                }
            }
            b.clear(); b.push_str("overwritten");
            m.set("k0", n); m.set("k37", 111); m.set("k5", 222);
            let ks = m.keys(); let vs = m.values(); let mut h: u64 = 7;
            for i in 0..ks.len() { h = mix(text(h, ks.get(i)), vs.get(i)); }
            h = mix(h, m.len());
            if m.has("zz") { h = mix(h, 5); }
            m.clear(); m.set("a", 1);
            mix(mix(mix(h, m.keys().len()), m.get("a")), m.len())
        }
        fn snapshots(n: u64) -> u64 {
            let mut t = StrBuf.new(); t.push_str("one"); let x = t.as_str();
            t.push_str("two"); let y = t.as_str();
            t.clear(); t.push_str("zzzzzz");
            let mut h = text(text(text(n, x), y), t.as_str());
            t.push_str(t.as_str()); let z = t.as_str();
            for i in 0..50 { t.push_u64(i); }
            text(text(h, x), z)
        }"#;
    let calls = [
        ("overwritten", 9, 391223),
        ("reinserted", 4, 122334),
        ("churn", 5000, 43722003),
        ("words", 999, 545100048),
        ("snapshots", 7, 243850779),
    ];
    on_every_engine(program, &calls);
    steady(program, &calls, 100, 1000);
}

#[test]
fn the_host_can_free_its_texts_and_nothing_else() {
    let client = axiom::parser::parse_module(
        r#"module client
        @client fn echo(x: str) -> str uses { Net } { @server { x } }
        @client fn shout(x: str) -> str uses { Net } { let y = Str.concat(x, "!"); @server { y } }
        @client fn part_of_the_module() -> str { "literal" }"#,
    )
    .unwrap();
    let bundle = axiom::tier_split::split_fullstack(&client).unwrap();
    let dir = std::env::temp_dir().join(format!("axiom-host-texts-{}", std::process::id()));
    axiom::tier_split::write_split_bundle(&bundle, &dir).unwrap();
    let script = r#"
import assert from 'node:assert/strict';
import fs from 'node:fs';
const { loadAxiomClient, writeStr, readStr, freeStr } = await import(`file://${DIR}/client_bridge.mjs`);
let down = false;
const transport = (path, body) => {
  if (down) throw new Error('down');
  return `{"ok":true,"result":${JSON.stringify(JSON.parse(body).args[0])}}`;
};
const { exports } = await loadAxiomClient(`${DIR}/client.wasm`, { transport });
const size = () => exports.memory.buffer.byteLength;
const refused = (str, of = exports) =>
  assert.throws(() => freeStr(of, str), WebAssembly.RuntimeError, `${str}`);

const text = 'x'.repeat(3000);
let after;
for (let i = 1; i <= 3000; i++) {
  const sent = writeStr(exports, text);
  const got = exports.shout(sent);
  assert.equal(readStr(exports, got), `${text}!`);
  freeStr(exports, sent);
  freeStr(exports, got);
  if (i === 100) after = size();
}
assert.equal(size(), after);

down = true;
for (let i = 0; i < 3; i++) {
  const sent = writeStr(exports, text);
  assert.throws(() => exports.echo(sent), /down/);
  freeStr(exports, sent);
  assert.equal(writeStr(exports, text), sent);
  freeStr(exports, sent);
}
down = false;

const kept = writeStr(exports, 'kept');
const freed = writeStr(exports, 'freed');
freeStr(exports, freed);
const strange = [1n, 1023n, kept - 16n, kept + 1n, kept + 16n, kept + (1n << 32n), 1n << 31n, -1n];
for (const str of [freed, ...strange]) refused(str);
const literal = exports.part_of_the_module();
for (const str of [literal, literal, 0n]) freeStr(exports, str);
assert.equal(readStr(exports, literal), 'literal');
const more = Array.from({ length: 200 }, (_, i) => writeStr(exports, `text ${i}`));
more.forEach((str, i) => assert.equal(readStr(exports, str), `text ${i}`));
assert.equal(readStr(exports, kept), 'kept');

// The argument of an import belongs to the program, which also frees the result.
const wasm = new WebAssembly.Module(fs.readFileSync(`${DIR}/client.wasm`));
let own, made;
const endpoint = (str) => {
  refused(str, own);
  return (made = writeStr(own, `${readStr(own, str)}?`));
};
const imports = { env: {}, rpc: {} };
for (const { module, name } of WebAssembly.Module.imports(wasm)) imports[module][name] = endpoint;
own = new WebAssembly.Instance(wasm, imports).exports;
const got = own.shout(writeStr(own, 'hi'));
assert.equal(readStr(own, got), 'hi!?');
refused(made, own);
freeStr(own, got);
"#;
    let script = script.replace("${DIR}", dir.to_str().unwrap());
    let out = std::process::Command::new("node")
        .args(["--input-type=module", "-e", &script])
        .output()
        .expect("Node.js is required to execute Wasm");
    std::fs::remove_dir_all(dir).unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
