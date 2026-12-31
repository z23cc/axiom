mod support;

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
