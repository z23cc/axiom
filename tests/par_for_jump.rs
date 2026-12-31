use axiom::{check::check_module, parser::parse_module};

fn errors(source: &str) -> Vec<String> {
    let module = parse_module(source).unwrap_or_else(|e| panic!("{e:?}\n{source}"));
    check_module(&module)
        .diagnostics
        .into_iter()
        .filter(|d| d.severity == "ERROR")
        .map(|d| d.message.to_string())
        .collect()
}

#[test]
fn par_for_rejects_a_return_value() {
    let found =
        errors("module m\nfn main() -> u64 uses { Task } { par_for i in 0..1 { return 7; } 3 }");
    assert!(found.iter().any(|m| m.contains("par_for")), "{found:?}");
}

#[test]
fn par_for_rejects_propagation_even_when_the_function_returns_option() {
    let found = errors(
        "module m
         fn read(n: u64) -> Option<u64> { if n == 0 { None } else { Some(n) } }
         fn f() -> Option<u64> uses { Task } {
             par_for i in 0..1 { let n = read(i)?; }
             Some(3)
         }
         fn main() -> u64 { 1 }",
    );
    assert!(found.iter().any(|m| m.contains("par_for")), "{found:?}");
}

#[test]
fn bare_return_and_closure_local_return_are_valid() {
    let found = errors(
        "module m
         fn main() -> u64 uses { Task } {
             par_for i in 0..2 {
                 let g = |x| if x == 0 { return 7; } else { x };
                 if g(i) == 7 { return; }
             }
             3
         }",
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn propagation_in_a_closure_is_diagnosed_at_the_closure() {
    let found = errors(
        "module m
         fn read(n: u64) -> Option<u64> { Some(n) }
         fn f() -> Option<u64> uses { Task } {
             par_for i in 0..1 { let g = |x| read(x)?; let n = g(i); }
             Some(3)
         }
         fn main() -> u64 { 1 }",
    );
    assert!(found.iter().any(|m| m.contains("a closure")), "{found:?}");
    assert!(!found.iter().any(|m| m.contains("par_for")), "{found:?}");
}
