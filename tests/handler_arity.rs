use crate::support;

fn check(source: &str, exit: i32) -> serde_json::Value {
    let (out, _) = support::cli(source, &["check", "--json"], exit);
    serde_json::from_str(&out).unwrap()
}

#[test]
fn an_extra_handler_parameter_cannot_capture_an_outer_binding() {
    let report = check(
        "module m\neffect E { fn op() -> u64; }
         fn main() -> u64 { let x = 9; handle E.op() with E { op(x) => x } }",
        2,
    );
    assert_eq!(
        report["tier0_diagnostics"][0]["code"], "ARG_COUNT_MISMATCH",
        "{report}"
    );
}

#[test]
fn a_handler_cannot_omit_an_unused_operation_parameter() {
    let report = check(
        "module m\neffect E { fn op(n: u64) -> u64; }
         fn main() -> u64 { handle E.op(7) with E { op() => 9 } }",
        2,
    );
    assert_eq!(
        report["tier0_diagnostics"][0]["code"], "ARG_COUNT_MISMATCH",
        "{report}"
    );
}

#[test]
fn matching_handler_parameters_allow_captures_and_renaming() {
    for source in [
        "module m\neffect E { fn op() -> u64; }
         fn main() -> u64 { let x = 9; handle E.op() with E { op() => x } }",
        "module m\neffect E { fn op(n: u64) -> u64; }
         fn main() -> u64 { handle E.op(7) with E { op(x) => x } }",
    ] {
        assert_eq!(check(source, 0)["status"], "OK", "{source}");
    }
}
