use crate::support;

use serde_json::Value;

fn check(source: &str, exit: i32) -> Value {
    let (out, _) = support::cli(source, &["check", "--json"], exit);
    serde_json::from_str(&out).unwrap()
}

#[test]
fn a_bare_door_variant_is_a_parse_error() {
    for name in ["Shut", "Shutt", "shut", "shutt"] {
        let source = format!(
            "module m
enum Door {{ Open, Shut, shut, Ajar }}
fn main() -> u64 {{
    match Door.Ajar {{ Door.Open => 1, {name} => 2 }}
}}"
        );
        let report = check(&source, 1);
        assert_eq!(report["status"], "FRONTEND_ERROR", "{report}");
        let error = &report["tier0_diagnostics"][0];
        assert_eq!(error["code"], "PARSE_ERROR", "{report}");
        assert_eq!(error["file"], "main.ax");
        assert_eq!(error["line"], 4);
        assert!(error["col"].as_u64().is_some_and(|col| col > 0), "{error}");
    }
}

#[test]
fn a_none_pattern_does_not_make_an_option_match_exhaustive() {
    let source = "module m
fn main() -> u64 { match Some(5){None=>0} }";
    let report = check(source, 2);
    assert!(
        report["tier0_diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "MATCH_NON_EXHAUSTIVE"),
        "{report}"
    );
}

#[test]
fn type_arguments_can_end_immediately_before_assignment() {
    for body in [
        "let xs: Vec<u64>= [1]; xs.len()",
        "let rows: Vec<Vec<u64>>= [[1]]; rows.len()",
    ] {
        let source = format!("module m\nfn main() -> u64 {{ {body} }}");
        assert_eq!(check(&source, 0)["status"], "OK");
        let text = axiom::fmt::format_source(&source).unwrap();
        assert!(text.contains("> = ["), "{text}");
        assert_eq!(axiom::fmt::format_source(&text).unwrap(), text);
    }
}

#[test]
fn greater_or_equal_remains_a_comparison() {
    let source = "module m\nfn main() -> u64 { if 5 >= 2 { 1 } else { 0 } }";
    assert_eq!(check(source, 0)["status"], "OK");
}

#[test]
fn comparisons_survive_speculative_type_parsing() {
    let source = "module m
fn f(x: bool, y: bool) -> u64 { if x && y { 1 } else { 0 } }
fn main() -> u64 {
    let N = 1; let b = 2; let c = 3; let d = 3;
    f(N < b, c >= d)
}";
    assert_eq!(check(source, 0)["status"], "OK");
}

#[test]
fn a_pattern_binding_cannot_shadow_a_parameter_or_local() {
    for item in [
        "fn f(x: u64, n: u64) -> u64 { match x { let n => 1 } }",
        "fn f(x: u64) -> u64 { let n = 2; match x { let n => 1 } }",
        "fn f(x: u64, n: u64) -> u64 { match (x, 1) { (let n, _) => 1 } }",
    ] {
        let report = check(&format!("module m\n{item}"), 2);
        assert!(
            report["tier0_diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "PATTERN_SHADOW"),
            "{item}\n{report}"
        );
    }
}

#[test]
fn fresh_patterns_guards_and_variant_bindings_remain_valid() {
    let source = "module m
fn fresh(x: u64) -> u64 { match x { let n => n } }
fn guarded(x: u64, n: u64) -> u64 { match x { let v if v == n => v, _ => 0 } }
fn payload(x: Option<u64>) -> u64 { match x { Some(n) => n, None => 0 } }
fn full(x: Option<u64>) -> u64 {
    match x { Option<u64>.Some as n => n.value, Option<u64>.None => 0 }
}";
    assert_eq!(check(source, 0)["status"], "OK");
}

#[test]
fn shorthand_struct_literals_before_if_and_match_blocks() {
    for body in [
        "if p == new Point { x } { 1 } else { 0 }",
        "if p == new Point { x } && true { 1 } else { 0 }",
        "if new Point { x } == p { 1 } else { 0 }",
        "if new Point { x }.x == x { 1 } else { 0 }",
        "match new Point { x } { _ => 1 }",
        "match new Point { x }.x { 7 => 1, _ => 0 }",
    ] {
        let source = format!(
            "module m\nstruct Point {{ x: u64 }}\nfn f(p: Point, x: u64) -> u64 {{ {body} }}\nfn main() -> u64 {{ f(new Point {{ x: 7 }}, 7) }}"
        );
        let text = axiom::fmt::format_source(&source).unwrap();
        let (out, _) = support::cli(&text, &["run"], 0);
        assert!(out.trim_end().ends_with("=> 1"), "{body}: {out}");
    }
}

#[test]
fn uppercase_conditions_and_nested_empty_match_keep_their_blocks() {
    let source = "module m
fn nested(V: ()) -> u64 { match match V {} { _ => 1 } }
fn pick(Flag: bool, x: u64) -> u64 { if Flag { x } else { 0 } }
fn main() -> u64 { pick(true, 42) + pick(false, 7) }";
    let (out, _) = support::cli(source, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 42"), "{out}");
}

#[test]
fn pattern_shadow_is_reported_once_in_decreases_unused_generics_and_or_patterns() {
    let generic = "fn f<T>(v: T, x: u64, n: u64) -> u64 { match x { let n => 1 } }";
    let with_option = format!("{generic}\nfn g() -> Option<u64> {{ Some(1) }}");
    for item in [
        "fn f(x: u64, n: u64) -> u64 decreases { match x { let n => 1 } } { x }",
        generic,
        &with_option,
        "fn f<T>(x: Option<T>, n: u64) -> u64 { match x { let n => 1 } }",
        "fn hide(p: (u64, u64)) -> u64 { let x = 100; let y = match p { (1, let x) | (let x, 1) => x, _ => 0 }; x + y }",
        "fn f(x: u64, n: u64) -> u64 { match (x, 1) { (let n, 0) | (let n, 1) => n, _ => 0 } }",
    ] {
        let report = check(&format!("module m\n{item}"), 2);
        let count = report["tier0_diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "PATTERN_SHADOW")
            .count();
        assert_eq!(count, 1, "{item}\n{report}");
    }
}

#[test]
fn a_pattern_binding_cannot_shadow_an_effect_handler_parameter() {
    let source = "module m
effect E { fn op(x: u64) -> u64; }
fn main() -> u64 { handle E.op(42) with E { op(n) => match 5 { let n => n } } }";
    let report = check(source, 2);
    assert_eq!(
        report["tier0_diagnostics"][0]["code"], "PATTERN_SHADOW",
        "{report}"
    );

    let fresh = source.replace("n => n", "x => n");
    let (out, _) = support::cli(&fresh, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 42"), "{out}");
}

#[test]
fn a_compound_assignment_reports_pattern_shadow_in_its_index_once() {
    let source = "module m
fn main() -> u64 {
    let n = 2;
    let mut y = [1];
    y[match 4 { let n => 0 }] += 1;
    y[0]
}";
    let report = check(source, 2);
    let diagnostics = report["tier0_diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{report}");
    assert_eq!(diagnostics[0]["code"], "PATTERN_SHADOW");
}

#[test]
fn independent_interpolations_keep_distinct_pattern_diagnostics() {
    let source = r#"module m
fn f(n: u64) -> str { f"文\n{{ok}} {match 1 { let n => n }} {match 2 { let n => n }}" }"#;
    let report = check(source, 2);
    let errors = report["tier0_diagnostics"].as_array().unwrap();
    assert_eq!(errors.len(), 2, "{report}");
    for (error, (byte, _)) in errors.iter().zip(source.match_indices("let n =>")) {
        assert_eq!(error["code"], "PATTERN_SHADOW");
        assert_eq!(error["line"], 2);
        assert_eq!(
            error["col"],
            source[..byte].rsplit('\n').next().unwrap().chars().count() + 1
        );
    }
}

#[test]
fn qualifying_a_constructor_preserves_the_payload() {
    for pat in ["Some(x)", "Option<u64>.Some(x)"] {
        let src = format!(
            r#"module m
fn main() -> u64 {{ match Some(5) {{ {pat} => Str.len(f"{{x}}"), None => 0 }} }}"#
        );
        let (out, _) = support::cli(&src, &["run"], 0);
        assert!(out.trim_end().ends_with("=> 1"), "{out}");
    }
    let src = "module m
fn f(v: Result<u64, u64>) -> u64 {
    match v {
        Result<u64, u64>.Ok(x) if x > 0 => x,
        Result<u64, u64>.Ok as y => y.value,
        Result<u64, u64>.Err(e) => e,
    }
}
fn main() -> u64 {
    f(new Result<u64, u64>.Ok { value: 40 }) + f(new Result<u64, u64>.Err { error: 2 })
}";
    let formatted = axiom::fmt::format_source(src).unwrap();
    let (out, _) = support::cli(&formatted, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 42"), "{out}");
}

#[test]
fn only_payload_patterns_take_parentheses() {
    for (pattern, hint) in [
        ("Door.Open(d)", "as d"),
        ("Door.Open(_)", "omit `(_)`"),
        ("Door<Open>(d)", ".Variant"),
        ("lib::Maybe<u64>.Some(s)", "as s"),
        ("Choice.Ok(x)", "as x"),
        ("Option<u64>.None(n)", "as n"),
    ] {
        let src = format!("module m\nfn f(x: Door) -> u64 {{ match x {{ {pattern} => 0 }} }}");
        let report = check(&src, 1);
        let error = &report["tier0_diagnostics"][0];
        assert_eq!(error["code"], "PARSE_ERROR", "{report}");
        assert_eq!(
            error["col"],
            src.lines().nth(1).unwrap().rfind('(').unwrap() + 1
        );
        assert!(
            error["message"].as_str().unwrap().contains(hint),
            "{report}"
        );
    }
}

#[test]
fn whole_and_payload_bindings_keep_their_meaning_after_printing() {
    let src = "module m
enum Maybe { Some { value: u64 }, None }
fn score(m: Maybe, o: Option<u64>) -> u64 {
    match (m, o) {
        (Maybe.Some as a, Option<u64>.Some(b)) if a.value == b => a.value + b,
        _ => 0,
    }
}
fn main() -> u64 { score(new Maybe.Some { value: 21 }, Some(21)) }";
    let tree = axiom::parser::parse_module(src).unwrap();
    let printed = axiom::fmt::format_module(&tree);
    assert!(printed.contains("Maybe.Some as a"), "{printed}");
    assert!(printed.contains("Option<u64>.Some(b)"), "{printed}");
    let (out, _) = support::cli(&printed, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 42"), "{out}");
}

#[test]
fn constructors_cannot_be_redeclared_or_captured() {
    for (name, owner) in [
        ("Some", "Option"),
        ("None", "Option"),
        ("Ok", "Result"),
        ("Err", "Result"),
    ] {
        for item in [
            "fn NAME(x: u64) -> u64 { x }",
            "fn f(NAME: u64) -> u64 { 0 }",
            "fn f() -> u64 { let NAME = 2; 0 }",
            "fn f() -> u64 { match Some(1) { Some(NAME) => 0, None => 1 } }",
        ] {
            let report = check(&format!("module m\n{}", item.replace("NAME", name)), 1);
            let error = &report["tier0_diagnostics"][0];
            assert_eq!(error["code"], "PARSE_ERROR", "{report}");
            assert_eq!(error["line"], 2);
            assert_eq!(error["col"], item.find("NAME").unwrap() + 1);
            assert!(
                error["message"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("reserved for the {owner} constructor")),
                "{report}"
            );
        }
    }
}

#[test]
fn comparisons_are_not_updates_and_double_signs_are_not_operators() {
    for expr in ["--x", "x--", "x--1", "++x", "x++"] {
        let source = format!("module m fn f() {{ let mut x = 3; {expr}; }}");
        let report = check(&source, 1);
        assert!(report.to_string().contains("operator"), "{report}");
    }
    for op in ["==", "!=", ">", ">=", "<", "<="] {
        let source = format!("module m fn f() {{ let mut x = 3; (x {op} 1); }}");
        let report = check(&source, 2);
        assert_eq!(
            report["tier0_diagnostics"][0]["code"], "DISCARDED_COMPARISON",
            "{report}"
        );
    }
    check(
        "module m fn f() -> bool { let mut x = 3; x -= 1; x += 1; x = 4; assert(x == 4); -(-x) == 4 }",
        0,
    );
    check(r#"module m fn f() -> str { /* -- */ "--" }"#, 0);
}

#[test]
fn discarded_branch_and_loop_results_are_checked() {
    for stmt in [
        "if true {x==1}",
        "if true {} else {x==1}",
        "match x {0=>x==1,_=>false};",
        "while false {x==1}",
        "for i in 0..1 {if true {x==1} else {false}}",
        "if true {match x {0=>x==1,_=>false}}",
    ] {
        let src = format!("module m fn f()->u64 {{let mut x=0; {stmt} x}}");
        let report = check(&src, 2);
        assert_eq!(
            report["tier0_diagnostics"][0]["code"], "DISCARDED_COMPARISON",
            "{report}"
        );
    }
    check(
        "module m fn f(x:u64)->bool {if x==0 {x==1} else {match x {1=>x==2,_=>false}}}",
        0,
    );
}

#[test]
fn a_scalar_cannot_redirect_a_call_to_an_outer_callback_or_function() {
    for param in ["f", "other"] {
        let src = format!(
            "module m
          fn f(x:u64)->u64 {{9}}
          fn apply({param}:fn(u64)->u64)->u64 {{let f=0; f(2)}}
          fn main()->u64 {{apply(|x|x+1)}}"
        );
        let report = check(&src, 2);
        assert_eq!(
            report["tier0_diagnostics"][0]["code"], "AMBIGUOUS_CALL",
            "{report}"
        );
        let fixed = src.replace("f(2)", "m::f(2)");
        let (out, _) = support::cli(&fixed, &["run"], 0);
        assert!(out.trim_end().ends_with("=> 9"), "{out}");
    }
}

#[test]
fn an_associated_call_cannot_switch_targets_with_the_local_type() {
    let declarations = "module m
        struct Foo { v: u64 }
        impl Foo { fn val() -> u64 { 1 } }
        struct Bar { v: u64 }
        impl Bar { fn val(self) -> u64 { self.v } }";
    for body in [
        "fn main()->u64 { let Foo = 123; Foo.val() }",
        "fn main()->u64 { let Foo = new Bar { v: 40 }; Foo.val() }",
        "fn f(Foo: Bar)->u64 { Foo.val() }",
        "fn f()->u64 { let Foo = [1]; Foo.val() }",
    ] {
        let report = check(&format!("{declarations}\n{body}"), 2);
        let error = &report["tier0_diagnostics"][0];
        assert_eq!(error["code"], "AMBIGUOUS_CALL", "{report}");
        assert!(error["message"].as_str().unwrap().contains("Foo.val"));
    }
    let source = format!(
        "{declarations}\nfn main()->u64 {{let bar = new Bar {{v:40}}; Foo.val()+bar.val()}}"
    );
    let (out, _) = support::cli(&source, &["run"], 0);
    assert!(out.trim_end().ends_with("=> 41"), "{out}");
}

#[test]
fn a_shadowed_stdlib_call_reports_the_conflict_at_the_receiver() {
    let source = r#"module m
fn main()->u64 {
    let Json = 3;
    let d = Json.parse("{}");
    d.len()
}"#;
    let report = check(source, 2);
    let errors = report["tier0_diagnostics"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{report}");
    assert_eq!(errors[0]["code"], "AMBIGUOUS_CALL");
    assert_eq!(errors[0]["line"], 4);
    assert!(
        errors[0]["message"]
            .as_str()
            .unwrap()
            .contains("Json.parse")
    );
}
