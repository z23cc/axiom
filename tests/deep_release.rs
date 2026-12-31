//! A list or a tree of any depth ends without a frame for each of its levels.
#[path = "support/engines.rs"]
mod engines;
mod support;
use engines::{runs, wasm_gives, ALL};
use support::cli;

const VEC: &str = "struct Node { n: u64, next: Vec<Node> }
fn main() -> u64 {
    let mut head: Vec<Node> = Vec.new();
    for i in 0..COUNT {
        let mut next: Vec<Node> = Vec.new();
        next.push(new Node { n: i, next: head });
        head = next;
    }
    head.get(0).n
}";
const MAP: &str = "struct Node { n: u64, next: Map<u64, Node> }
fn main() -> u64 {
    let mut head = Map<u64, Node>.new();
    for i in 0..COUNT {
        let mut next = Map<u64, Node>.new();
        next.set(1, new Node { n: i, next: head });
        head = next;
    }
    head.get(1).n
}";
const OPTION: &str = "struct Node { n: u64, next: Option<Vec<Node>> }
fn main() -> u64 {
    let mut head: Vec<Node> = Vec.new();
    head.push(new Node { n: 0, next: None });
    for i in 0..COUNT {
        let mut next: Vec<Node> = Vec.new();
        next.push(new Node { n: i, next: Some(head) });
        head = next;
    }
    head.get(0).n
}";

#[test]
fn a_long_list_ends_on_every_engine() {
    for source in [VEC, MAP, OPTION] {
        runs(&source.replace("COUNT", "20000"), &[&["run"]], "19999");
        for &args in ALL {
            if args != ["run"] {
                runs(&source.replace("COUNT", "1000000"), &[args], "999999");
            }
        }
    }
    wasm_gives(&VEC.replace("COUNT", "200000"), 199999);
}

/// Two containers in a value, types that contain each other, and parts of other types after them.
#[test]
fn a_tree_gives_all_of_its_memory_back() {
    let source = "
        struct Tree { n: u64, left: Vec<Tree>, right: Vec<Tree> }
        struct A { n: u64, all: Vec<B> }
        struct B { a: Map<u64, A>, names: Vec<str>, rows: Vec<Vec<u64>> }
        struct Rows { n: u64, rows: Vec<Vec<Rows>> }
        fn tree(d: u64) -> Vec<Tree> {
            let mut v: Vec<Tree> = Vec.new();
            if d > 0 { v.push(new Tree { n: d, left: tree(d - 1), right: tree(d - 1) }); }
            v
        }
        fn mutual(d: u64) -> Vec<B> {
            let mut v: Vec<B> = Vec.new();
            if d > 0 {
                let mut a = Map<u64, A>.new();
                a.set(d, new A { n: d, all: mutual(d - 1) });
                v.push(new B { a: a, names: [\"x\"], rows: [[d], [d]] });
            }
            v
        }
        fn rows(d: u64) -> Vec<Vec<Rows>> {
            let mut v: Vec<Vec<Rows>> = Vec.new();
            if d > 0 {
                let mut row: Vec<Rows> = Vec.new();
                row.push(new Rows { n: d, rows: rows(d - 1) });
                row.push(new Rows { n: d, rows: rows(d - 1) });
                v.push(row);
            }
            v
        }
        fn work() -> u64 {
            let t = tree(5);
            let m = mutual(5);
            let r = rows(5);
            t.get(0).n + m.get(0).a.get(5).n + r.get(0).get(1).n
        }
        fn main() -> u64 uses { Mem } {
            let before = Mem.live_allocs();
            let mut sum = 0;
            for i in 0..3 { sum += work(); }
            sum * 100 + Mem.live_allocs() - before
        }";
    runs(source, ALL, "4500");
}

/// The value first, then its parts from the first to the last, each with all that is in it.
#[test]
fn the_drops_in_a_tree_keep_their_order() {
    let source = "module m
        struct R { id: u64 }
        impl Drop for R { fn drop(self) uses { Console } { Console.print(\"r\", self.id); } }
        struct Tree { n: u64, kids: Map<u64, Tree>, own: R, more: Map<u64, R> }
        impl Drop for Tree {
            fn drop(self) uses { Console } { Console.print(\"tree\", self.n); }
        }
        fn tree(d: u64, n: u64) -> Map<u64, Tree> uses { Console } {
            let mut m = Map<u64, Tree>.new();
            if d > 0 {
                for i in 0..2 {
                    let at = n * 10 + i;
                    let mut more = Map<u64, R>.new();
                    more.set(1, new R { id: at + 5 });
                    let kids = tree(d - 1, at);
                    m.set(i, new Tree { n: at, kids: kids, own: new R { id: at }, more: more });
                }
            }
            m
        }
        fn main() -> u64 uses { Console } { let t = tree(2, 1); t.len() }";
    let mut events = Vec::new();
    for kid in [10, 11] {
        events.push(format!("tree {kid}"));
        for at in [kid * 10, kid * 10 + 1] {
            events.extend([format!("tree {at}"), format!("r {at}")]);
            events.push(format!("r {}", at + 5));
        }
        events.extend([format!("r {kid}"), format!("r {}", kid + 5)]);
    }
    for args in ALL {
        let (out, _) = cli(source, args, 0);
        let is_event = |line: &&str| line.starts_with("tree ") || line.starts_with("r ");
        let found: Vec<_> = out.lines().filter(is_event).collect();
        assert_eq!(found, events, "{args:?}: {out}");
    }
}
