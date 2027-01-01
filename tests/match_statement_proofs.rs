//! A proof follows the statements in the arms of a `match`.
use axiom::acp::analyze_source;
use axiom::smt::VerifyStatus;

fn status(function: &str) -> VerifyStatus {
    let items = "enum Shape { Dot, Line { len: u64 }, Box { w: u64, h: u64 } }";
    let report = analyze_source(&format!("module m\n{items}\n{function}")).unwrap();
    assert!(
        !report.tier0.has_errors(),
        "{function}: {:?}",
        report.tier0.diagnostics
    );
    let f = report.tier1.into_iter().find(|f| f.fn_name == "f");
    f.unwrap().status
}

/// `function` is proven, and after each change of `$` to a wrong text it is not.
fn proven_unless(function: &str, right: &str, wrong: &[&str]) {
    let source = function.replace('$', right);
    assert_eq!(status(&source), VerifyStatus::Proven, "{source}");
    for wrong in wrong {
        let source = function.replace('$', wrong);
        assert_ne!(status(&source), VerifyStatus::Proven, "{source}");
    }
}

#[test]
fn an_arm_can_assign() {
    proven_unless(
        "fn f(n: Option<u64>) -> u64 requires { n.unwrap_or(0) < 100 } ensures |r| { r >= 1, r <= 100 } {
            let mut seen = 1;
            match n { Some(x) => { seen += x; } None => { $ } }
            seen
        }",
        "",
        &["seen = 0;", "seen = 101;"],
    );
}

#[test]
fn an_arm_can_return_early() {
    proven_unless(
        "fn f(n: Option<u64>) -> u64 ensures |r| { r >= 1 } {
            let x = match n { Some(x) => { if x == 0 { return $; } x } None => { return 7; } };
            x
        }",
        "1",
        &["0", "x"],
    );
    proven_unless(
        "fn f(k: u64) -> u64 ensures |r| { r <= 2 } {
            match k { 0 => { return $; } 1..3 => { let a = k; return a; } _ => {} }
            2
        }",
        "0",
        &["3"],
    );
    proven_unless(
        "fn f(k: u64) -> u64 ensures |r| { r < 5 } {
            return match k { let w if w < 5 => { let a = w; if a == 9 { return 9; } a } _ => { $ } };
        }",
        "4",
        &["5", "k"],
    );
}

/// The facts that an arm needs are those of its pattern, and not of the arms before it.
#[test]
fn each_arm_knows_its_pattern() {
    proven_unless(
        "fn f(a: u64, b: bool) -> u64 ensures |r| { r <= 20 } {
            let mut out = 0;
            match (a, b) {
                (0..10, true) => { out = a * 2; }
                (let x, _) if x < 10 => { assert($); out = x; }
                _ => { out = 20; }
            }
            out
        }",
        "!b",
        &["b", "x < 9"],
    );
}

#[test]
fn a_loop_can_match() {
    proven_unless(
        "fn f(v: Vec<u64>) -> u64 ensures |r| { r <= v.len() } {
            let mut i = 0;
            let mut zeros = 0;
            while i < v.len() invariant { i <= v.len(), zeros <= i } decreases { v.len() - i } {
                match v[i] { 0 => { zeros += $; } _ => {} }
                i += 1;
            }
            zeros
        }",
        "1",
        &["2"],
    );
}

#[test]
fn a_match_of_an_enum_follows_each_variant() {
    proven_unless(
        "fn f(s: Shape) -> u64 ensures |r| { r <= 10 } {
            let mut size = 0;
            match s {
                Shape.Dot => { size = 1; }
                Shape.Line as line => { if line.len > 10 { return $; } size = line.len; }
                Shape.Box as area => { if area.w < 3 && area.h < 3 { size = area.w * area.h; } }
            }
            size
        }",
        "10",
        &["line.len"],
    );
}

#[test]
fn a_fault_in_an_arm_is_not_proven() {
    proven_unless(
        "fn f(v: Vec<u64>, k: Option<u64>) -> u64 ensures |r| { r <= 9 } {
            let mut a = 0;
            match k { Some(i) => { if $ { a = v[i] % 10; } } None => { a = 9; } }
            a
        }",
        "i < v.len()",
        &["true", "i <= v.len()"],
    );
}

/// The values after an `if` with statements in a `let`.
#[test]
fn a_let_can_branch_with_statements() {
    proven_unless(
        "fn f(a: u64) -> u64 ensures |r| { r >= 1, r <= 9 } {
            let mut n = 1;
            let x = if a > 8 { n += 1; 7 } else { let b = $; b };
            x + n
        }",
        "a",
        &["a + 1"],
    );
}

/// A container from an arm can have a second name, which a proof would not follow.
#[test]
fn a_container_from_an_arm_is_not_followed() {
    let source = "fn f(take a: Vec<u64>, k: u64) -> u64 ensures |r| { r == 1 } {
        let mut w = match k { 0 => { let b = k; if b == 1 { return 1; } a } _ => { let c: Vec<u64> = []; c } };
        w.push(1);
        w.len()
    }";
    assert_ne!(status(source), VerifyStatus::Proven);
}
