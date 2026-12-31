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
