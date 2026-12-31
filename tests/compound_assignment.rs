#[path = "support/engines.rs"]
mod engines;
mod support;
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
        let program = format!("module m fn wipe(mut x:u64)->u64{{x=100;1}} fn wrap(x:u64)->u64{{x}} fn main() -> u64 {{ let mut x=5; {} x }}", &source[1..source.len()-1]);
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
