#[path = "support/engines.rs"]
mod engines;
mod support;

use axiom::{parser::parse_module, runtime::Interpreter};

const SOURCE: &str = "module m
    table T { n: u64 }
    fn main() -> Key<T> uses { T } {
        T.insert(10);
        T.insert(20)
    }";

#[test]
fn the_cli_prints_the_row_number_of_a_returned_key() {
    engines::runs(SOURCE, engines::ALL, "1");
}

#[test]
fn the_interpreter_keeps_the_table_name_in_the_key_display() {
    let module = parse_module(SOURCE).unwrap();
    let mut interpreter = Interpreter::new(&module, 42);
    let key = interpreter.call_fn("main", &mut []).unwrap();
    assert_eq!(key.display(), "Key<T>#1");
}

#[test]
fn snapshot_keys_keep_the_table_name_in_text() {
    let source = r#"module m
        table T { n: u64 }
        fn main() -> u64 uses { T, Console } {
            let a = T.insert(10);
            let b = T.insert(20);
            let mut m = Map<Key<T>, Key<T>>.new();
            m.set(a, b);
            let keys = m.keys();
            let values = m.values();
            let x = keys[0];
            let y = values.get(0);
            let mut buf = StrBuf.new();
            buf.push_str(f"{x} {y}");
            Console.print(x, y);
            if Str.eq(buf.as_str(), "Key<T>#0 Key<T>#1") && Str.eq(f"{y}", "Key<T>#1") { 42 } else { 0 }
        }"#;
    for args in engines::ALL {
        let (out, _) = support::cli(source, args, 0);
        assert!(
            out.lines().any(|line| line == "Key<T>#0 Key<T>#1"),
            "{args:?} {out}"
        );
        assert!(out.trim_end().ends_with(" 42"), "{args:?} {out}");
    }
}
