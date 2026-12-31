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
        assert!(parse_block_str(source).is_err(), "accepted {source}");
    }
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
