#[path = "support/engines.rs"]
mod engines;
mod support;

fn program(body: &str) -> String {
    format!("module m\nfn main() -> u64 {{ {body} }}\n")
}

#[test]
fn destructuring_reads_fields_by_index_regardless_of_initializer_order() {
    engines::runs(
        &program("let (x,y)=new Tuple2{_1:[2],_0:[1]}; x[0]+y[0]"),
        engines::ENGINES,
        "3",
    );
    for body in [
        "let (x,y)=new Tuple2{_1:[2],_0:[1]}; x[0]",
        "let (x, _) = new Tuple2 { _1: 2, _0: 1 }; x",
        "let pair = new Tuple2 { _1: 2, _0: 1 }; let (x, _) = pair; x",
        "let (x, _) = new Tuple2 { _1: true, _0: 1 }; x",
        "let pair = new Tuple2 { _1: true, _0: 1 }; let (x, _) = pair; x",
    ] {
        engines::runs(&program(body), engines::ENGINES, "1");
    }
}

#[test]
fn destructuring_rejects_an_invalid_field_even_in_an_ignored_position() {
    for body in [
        "let (x, _) = new Tuple2 { _0: 1, _2: 2 }; x",
        "let pair = new Tuple2 { _0: 1, _2: 2 }; let (x, _) = pair; x",
    ] {
        support::cli(&program(body), &["check"], 2);
    }
}

#[test]
fn ignored_positions_count_toward_tuple_arity() {
    for body in [
        "let (x, _, _) = (1, 2); x",
        "let pair = (1, 2); let (x, _, _) = pair; x",
        "let triple = (1, 2, 3); let (x, _) = triple; x",
    ] {
        support::cli(&program(body), &["check"], 2);
    }
}

#[test]
fn an_all_wildcard_tuple_pattern_still_requires_a_tuple() {
    support::cli(&program("let (_, _) = 123; 0"), &["check"], 2);
    support::cli(&program("let n = 123; let (_, _) = n; 0"), &["check"], 2);
}

#[test]
fn printing_tuple_patterns_preserves_wildcards_mutability_and_user_bindings() {
    use axiom::fmt::{format_module, same_program};
    use axiom::parser::parse_module;

    for (body, expected) in [
        ("let (x, _) = p; x", "1"),
        ("let (_, mut y): (u64, u64) = p; y += 3; y", "5"),
        ("let (_, _) = p; 7", "7"),
        ("let own_tuple = 40; let (x, _) = p; own_tuple + x", "41"),
        ("let tuple2_0 = p; let x = tuple2_0._1; x", "2"),
    ] {
        let body = body.replace("own_tuple", "__tup_0");
        let source = format!(
            "module m\nfn f(p: (u64, u64)) -> u64 {{ {body} }}\nfn main() -> u64 {{ f((1, 2)) }}\n"
        );
        let original = parse_module(&source).unwrap();
        let printed = format_module(&original);
        let reparsed = parse_module(&printed).unwrap_or_else(|err| panic!("{printed}\n{err:?}"));
        assert!(same_program(&original, &reparsed), "{source}\n{printed}");
        for program in [&source, &printed] {
            engines::runs(program, engines::ENGINES, expected);
        }
    }
}
