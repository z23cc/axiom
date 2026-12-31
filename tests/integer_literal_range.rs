#[path = "support/engines.rs"]
mod engines;
mod support;

#[test]
fn i64_checks_literal_range_on_either_side_of_an_operator() {
    let header = "module m\nfn main() -> u64 { let n: i64 = -1;";
    for op in ["==", "!=", "<", "<=", ">", ">=", "+", "&", ">>", "+%"] {
        for (lhs, rhs) in [("U64.MAX", "n"), ("n", "U64.MAX")] {
            let source = format!("{header} let r = {lhs} {op} {rhs}; 0 }}");
            engines::no_check(&source, "TYPE_MISMATCH", "out of range for i64");
        }
    }
    let source = format!("{header} if I64.from_bits(U64.MAX) == n {{ 1 }} else {{ 0 }} }}");
    engines::agree(&source, 1);
}
