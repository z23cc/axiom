use crate::engines;
use axiom::parser::parse_block_str;

#[test]
fn compound_assignment_rejects_a_mutating_index_under_a_field() {
    for source in [
        "{ y[match 4 { let n => 0 }] *= 1; }",
        "{ T[T.insert(3)].a *= 2; }",
        "{ T[T.insert(3)].a +%= 2; }",
        "{ T[key(T.insert(3))].a *= 2; }",
    ] {
        assert!(parse_block_str(source).is_err(), "accepted {source}");
    }
}

#[test]
fn compound_assignment_rejects_mutating_the_target_on_the_right() {
    for source in [
        "{ x += wipe(mut x); }",
        "{ x +%= wipe(mut x); }",
        "{ x /= wipe(mut x); }",
        "{ x -= wipe(mut x); }",
        "{ x += 1 + wrap(wipe(mut x)); }",
        "{ x +%= 1 + wrap(wipe(mut x)); }",
    ] {
        let program = format!(
            "module m fn wipe(mut x:u64)->u64{{x=100;1}} fn wrap(x:u64)->u64{{x}} fn main() -> u64 {{ let mut x=5; {} x }}",
            &source[1..source.len() - 1]
        );
        engines::no_check(&program, "COMPOUND_TARGET_WRITE", "may modify");
    }
}

#[test]
fn compound_updates_respect_scopes_and_receiver_modes() {
    engines::runs(
        "module m fn main()->u64{let mut x=1;x+=[2].map(|x|x).get(0);x}",
        engines::ENGINES,
        "3",
    );
    engines::runs(
        "module m struct P{x:u64} impl P{fn read(self)->u64{self.x}}
         fn main()->u64{let mut p=new P{x:1};p.x+=p.read();p.x}",
        engines::ENGINES,
        "2",
    );
    engines::no_check(
        "module m struct P{x:u64} impl P{fn get(mut self)->u64{self.x=100;1}}
         fn main()->u64{let mut p=new P{x:1};p.x+=p.get();p.x}",
        "COMPOUND_TARGET_WRITE",
        "may modify",
    );
}

const OPERATORS: [&str; 10] = ["*", "/", "%", "+%", "-%", "*%", "&", "|", "^", "<<"];

#[test]
fn every_operator_has_a_compound_assignment() {
    let mut cases = Vec::new();
    for op in OPERATORS.iter().chain(&[">>"]) {
        // All of the right side is one operand.
        cases.push(format!(
            "let mut x = 1003; x {op}= 2 | 5; if x == (1003 {op} (2 | 5)) {{ 1 }} else {{ 0 }}"
        ));
        cases.push(format!(
            "let mut v = [7, 1003]; let i = 0; v[i + 1] {op}= 3; if v[1] == (1003 {op} 3) && v[0] == 7 {{ 1 }} else {{ 0 }}"
        ));
        cases.push(format!(
            "let mut p = new P {{ x: 1003, y: -1003 }}; p.x {op}= 3; if p.x == (1003 {op} 3) {{ 1 }} else {{ 0 }}"
        ));
    }
    for (op, value) in [("%", -1), ("-%", -1006), ("*%", -3009), (">>", -126)] {
        cases.push(format!(
            "let mut p = new P {{ x: 0, y: -1003 }}; p.y {op}= 3; if p.y == {value} {{ 1 }} else {{ 0 }}"
        ));
    }
    let cases: Vec<_> = cases.iter().map(|body| (body.as_str(), 1)).collect();
    engines::agree_all("struct P { x: u64, y: i64 }", "", &cases);
    engines::runs(
        "module m table T { a: u64 } fn main() -> u64 uses { T } {
             let k = T.insert(12); T[k].a ^= 5; T[k].a <<= 3; T[k].a %= 50; T[k].a
         }",
        engines::ALL,
        "22",
    );
}

#[test]
fn a_compound_assignment_runs_its_target_once_or_is_refused() {
    for op in OPERATORS.iter().chain(&[">>"]) {
        for source in [
            format!("{{ v[next(mut n)] {op}= 1; }}"),
            format!("{{ T[T.insert(3)].a {op}= 2; }}"),
            format!("{{ v[0] {op}= next(mut v); }}"),
        ] {
            assert!(parse_block_str(&source).is_err(), "accepted {source}");
        }
        let source = format!(
            "module m fn wipe(mut x: u64) -> u64 {{ x = 100; 1 }}
             fn main() -> u64 {{ let mut x = 5; x {op}= wipe(mut x); x }}"
        );
        engines::no_check(&source, "COMPOUND_TARGET_WRITE", "may modify");
    }
}

#[test]
fn a_compound_assignment_keeps_the_faults_and_the_proof_of_its_operator() {
    for (contract, body) in [
        ("ensures |r| { r < 8 }", "let mut y = x; y %= 8; y"),
        (
            "requires { x < 100 } ensures |r| { x < 3 || r == x - 3 }",
            "let mut y = x; y -%= 3; y",
        ),
        (
            "requires { x < 100 } ensures |r| { r == x * 3 }",
            "let mut y = x; y *%= 3; y",
        ),
    ] {
        let source = format!("module m fn f(x: u64) -> u64 {contract} {{ {body} }}");
        let report = axiom::acp::analyze_source(&source).unwrap();
        assert_eq!(report.tier1[0].status.as_str(), "PROVEN", "{source}");
    }
    for (contract, body) in [
        ("ensures |r| { r < 7 }", "let mut y = x; y %= 8; y"),
        ("ensures |r| { r <= 9 }", "let mut y = 9; y %= x; y"),
        ("ensures |r| { r <= x }", "let mut y = x; y -%= 3; y"),
        ("ensures |r| { r >= x }", "let mut y = x; y *%= 3; y"),
        ("ensures |r| { r == x }", "let mut y = x; y &= 7; y"),
        ("ensures |r| { r == x }", "let mut y = x; y |= 7; y"),
        ("ensures |r| { r == x }", "let mut y = x; y ^= 7; y"),
        ("ensures |r| { r >= x }", "let mut y = x; y <<= 1; y"),
        ("ensures |r| { r == x }", "let mut y = x; y >>= 1; y"),
    ] {
        let source = format!("module m fn f(x: u64) -> u64 {contract} {{ {body} }}");
        let report = axiom::acp::analyze_source(&source).unwrap();
        assert!(report.tier1[0].status.blocks_codegen(), "{source}");
    }
}

#[test]
fn a_type_can_end_right_before_the_sign_of_an_assignment() {
    let spaced = "module m\nfn main() -> u64 { let v: Vec<Vec<u64>> = [[1, 2]]; v.len() }\n";
    let source = spaced.replace("> =", ">=");
    engines::agree(&source, 1);
    assert_eq!(axiom::fmt::format_source(&source).unwrap(), spaced);
}

#[test]
fn compound_assignment_accepts_simple_arithmetic() {
    for source in [
        "{ T[i + 1].a *= 2; }",
        "{ T[i + 1].a +%= 2; }",
        "{ x += y * 2; }",
        "{ x +%= y * 2; }",
        "{ x /= y + 1; x -= y * 2; }",
    ] {
        parse_block_str(source).unwrap_or_else(|err| panic!("{source}: {err:?}"));
    }
}

#[test]
fn indexed_field_compound_assignment_rejects_a_call_without_arguments() {
    assert!(parse_block_str("{ T[i].a *= reset(); }").is_err());
}

#[test]
fn direct_index_addition_still_accepts_calls_on_both_sides() {
    parse_block_str("{ v[key()] += wipe(mut v); }").unwrap();
}
