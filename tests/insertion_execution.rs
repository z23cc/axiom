use crate::support::changed;
use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, Value};

const SORT: &str = include_str!("../examples/insertion_check/sort.ax");
const INPUT: &str = "
fn empty() -> Vec<u64> { [] }
fn append(take v: Vec<u64>, x: u64) -> Vec<u64> { v.push(x); v }
";

fn runner(source: &str) -> impl Fn(&[u64]) -> Vec<u64> + use<> {
    let module = parse_module(&format!("{source}\n{INPUT}")).unwrap();
    move |xs| {
        let mut vm = Interpreter::new(&module, 0);
        let mut call = |name: &str, args: &mut [Value]| {
            vm.call_fn(name, args)
                .unwrap_or_else(|e| panic!("{name} on {xs:?}: {}", e.display()))
        };
        let mut v = call("empty", &mut []);
        for &x in xs {
            v = call("append", &mut [v, Value::U64(x)]);
        }
        let Value::VecHandle(id) = call("sort", &mut [v]) else {
            panic!("sort did not return a vector");
        };
        vm.world.vecs[id]
            .iter()
            .map(|value| match value {
                Value::U64(x) => x,
                other => panic!("unexpected element {other:?}"),
            })
            .collect()
    }
}

#[test]
fn both_orders_and_tie_rules_match_rust() {
    let (prefix, suffix) = SORT.split_once(" > v[j]").unwrap();
    let increasing: Vec<u64> = (0..32).collect();
    let decreasing: Vec<u64> = increasing.iter().rev().copied().collect();
    let mixed = [u64::MAX, 1 << 63, 0, 1, (1 << 63) - 1, 1, 0].repeat(5);
    for (op, descending) in [(">", false), (">=", false), ("<", true), ("<=", true)] {
        let source = format!("{prefix} {op} v[j]{suffix}");
        let sort = runner(&source);
        let check = |xs: &[u64]| {
            let mut expected = xs.to_vec();
            expected.sort_unstable();
            if descending {
                expected.reverse();
            }
            assert_eq!(sort(xs), expected, "comparison {op}, input {xs:?}");
        };
        let mut cases = 0;
        for n in 0..=6 {
            for mut code in 0..3usize.pow(n) {
                let mut xs = [0; 6];
                for x in &mut xs[..n as usize] {
                    *x = [0, 1, u64::MAX][code % 3];
                    code /= 3;
                }
                check(&xs[..n as usize]);
                cases += 1;
            }
        }
        assert_eq!(cases, 1093);
        check(&increasing);
        check(&decreasing);
        check(&mixed);
    }
}

#[test]
fn copying_instead_of_swapping_keeps_order_but_loses_a_duplicate() {
    let wrong = changed(SORT, "v[j - 1] = v[j];", "v[j - 1] = t;");
    let input = [0, 1, 0, 1];
    let output = runner(&wrong)(&input);
    assert_eq!(output, [0, 1, 1, 1]);
    let mut expected = input;
    expected.sort_unstable();
    assert_ne!(output, expected);
}
