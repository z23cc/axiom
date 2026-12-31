use crate::support;

use axiom::check::check_module;
use axiom::parser::parse_module;

fn program(binding: &str) -> String {
    format!(
        "module m
         enum E {{ X, Y }}
         struct S {{ X: E }}
         fn main() -> u64 {{
             let {binding} = new S {{ X: E.Y }};
             match {binding}.X {{ E.X => 1, E.Y => 2 }}
         }}"
    )
}

#[test]
fn ambiguous_field_and_enum_variant_suggests_renaming() {
    let module = parse_module(&program("E")).unwrap();
    let check = check_module(&module);
    assert!(
        check.diagnostics.iter().any(|d| {
            d.severity == "ERROR"
                && d.code == "AMBIGUOUS_NAME"
                && d.message.contains("ambiguous")
                && d.message.contains("E.X")
                && d.suggestions.iter().any(|s| s.contains("rename"))
        }),
        "{:?}",
        check.diagnostics
    );
}

#[test]
fn renamed_receiver_reads_the_stored_variant() {
    let (out, _) = support::cli(&program("s"), &["run"], 0);
    assert!(out.trim_end().ends_with("=> 2"), "{out}");
}
