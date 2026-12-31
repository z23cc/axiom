#[path = "support/engines.rs"]
mod engines;
mod support;

fn program(body: &str) -> String {
    format!("module m\nfn main() -> u64 {{ {body} }}\n")
}

#[test]
fn destructuring_reads_fields_by_index_regardless_of_initializer_order() {
    for body in [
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
