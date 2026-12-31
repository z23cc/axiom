use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, Value};

const ARGSORT: &str = include_str!("../examples/insertion_check/argsort.ax");
const INPUT: &str = "
fn empty() -> Vec<u64> { Vec.new() }
fn append(take v: Vec<u64>, x: u64) -> Vec<u64> { v.push(x); v }
";

fn runner(op: &str) -> impl Fn(&[u64]) -> Vec<usize> + use<> {
    let (left, right) = ARGSORT.split_once(" > v.get(ids.get(j))").unwrap();
    let source = format!("{left} {op} v.get(ids.get(j)){right}\n{INPUT}");
    let module = parse_module(&source).unwrap();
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
        let Value::VecHandle(id) = call("argsort", &mut [v]) else {
            panic!("argsort did not return a vector");
        };
        vm.world.vecs[id]
            .iter()
            .map(|value| match value {
                Value::U64(i) => usize::try_from(i).unwrap(),
                other => panic!("unexpected index {other:?}"),
            })
            .collect()
    }
}

#[test]
fn argsort_orders_keys_and_exposes_the_tie_rule() {
    for (op, ascending, stable) in [
        (">", true, true),
        (">=", true, false),
        ("<", false, true),
        ("<=", false, false),
    ] {
        let argsort = runner(op);
        let mut cases = 0;
        for n in 0..=6usize {
            let indices: Vec<_> = (0..n).collect();
            for mut code in 0..3usize.pow(n as u32) {
                let mut data = [0; 6];
                for x in &mut data[..n] {
                    *x = [0, 1, u64::MAX][code % 3];
                    code /= 3;
                }
                let xs = &data[..n];
                let ids = argsort(xs);
                let mut permutation = ids.clone();
                permutation.sort_unstable();
                assert_eq!(permutation, indices, "{op} on {xs:?} returned {ids:?}");
                for pair in ids.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    if xs[a] == xs[b] {
                        assert_eq!(a < b, stable, "tie: {op} on {xs:?} returned {ids:?}");
                    } else {
                        assert_eq!(xs[a] < xs[b], ascending, "{op} on {xs:?} returned {ids:?}");
                    }
                }
                cases += 1;
            }
        }
        assert_eq!(cases, 1093);
    }
}
