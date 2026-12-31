use crate::support;

const PAIR: &str = include_str!("../examples/compare_exchange/pair.ax");

#[test]
fn comparison_must_order_preserve_and_leave_other_positions_untouched() {
    let check = |source: &str, expected: &str| {
        let exit = if expected == "PROVEN" { 0 } else { 2 };
        let (json, _) = support::cli(source, &["check", "--json", "--no-cache"], exit);
        let report: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            report["tier1_verifications"][0]["status"], expected,
            "{report}"
        );
    };
    check(PAIR, "PROVEN");
    for bad in [
        PAIR.replace("> v.get(j)", "< v.get(j)"),
        PAIR.replace("v.set(j, t)", "v.set(j, v.get(i))"),
        PAIR.replace("v.set(j, t);", "v.set(j, t); if i > 0 { v.set(0, t); }"),
        PAIR.replace("    v\n}", "    v.push(0);\n    v\n}"),
    ] {
        check(&bad, "PROOF_FAILED");
    }
}

#[test]
fn four_wire_sort_preserves_the_count_of_every_key() {
    let source = include_str!("../examples/compare_exchange/four.ax");
    let check = |program: &str, exit| {
        let (json, _) = support::cli(program, &["check", "--json", "--no-cache"], exit);
        let report: serde_json::Value = serde_json::from_str(&json).unwrap();
        let expected = if exit == 0 { "PROVEN" } else { "PROOF_FAILED" };
        assert_eq!(
            report["tier1_verifications"][0]["status"], expected,
            "{report}"
        );
    };
    check(source, 0);
    // Omitting the last comparator preserves counts but can leave an inversion.
    let (before, _) = source.rsplit_once("    if v.get(1) > v.get(2)").unwrap();
    check(&format!("{before}    v\n}}\n"), 2);
    // Cloning the smaller neighbor keeps the output ordered but loses a value.
    check(
        &source.replace(
            "v.set(2, t);\n    }\n    v",
            "v.set(2, v.get(1));\n    }\n    v",
        ),
        2,
    );
}
