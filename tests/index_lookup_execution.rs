use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, Value};

const SOURCE: &str = include_str!("../examples/index_lookup/search.ax");
const HELPERS: &str = "
fn empty() -> Vec<u64> { Vec.new() }
fn append(take v: Vec<u64>, x: u64) -> Vec<u64> { v.push(x); v }
fn span_lo(s: Span) -> u64 { s.lo }
fn span_hi(s: Span) -> u64 { s.hi }
";

fn vector(vm: &mut Interpreter<'_>, values: impl Iterator<Item = u64>) -> Value {
    let mut v = vm.call_fn("empty", &mut []).unwrap();
    for x in values {
        v = vm.call_fn("append", &mut [v, Value::U64(x)]).unwrap();
    }
    v
}

#[test]
fn equal_range_returns_all_original_positions_in_stable_order() {
    let (_, sort) = include_str!("../examples/stable_indices/argsort.ax")
        .split_once('\n')
        .unwrap();
    let module = parse_module(&format!("{SOURCE}\n{sort}\n{HELPERS}")).unwrap();
    let mut queries = 0;
    for n in 0..=5usize {
        for mut code in 0..3usize.pow(n as u32) {
            let mut data = vec![0; n];
            for x in &mut data {
                *x = [0, 1, u64::MAX][code % 3];
                code /= 3;
            }
            let mut ids: Vec<_> = (0..n).collect();
            ids.sort_by_key(|&i| data[i]);
            let mut vm = Interpreter::new(&module, 0);
            let values = vector(&mut vm, data.iter().copied());
            let indices = vm
                .call_fn("argsort", &mut [values.clone(), Value::U64(0)])
                .unwrap();
            let Value::VecHandle(id) = indices else {
                panic!("expected index vector")
            };
            let actual: Vec<_> = vm.world.vecs[id]
                .iter()
                .map(|value| match value {
                    Value::U64(x) => usize::try_from(x).unwrap(),
                    _ => panic!("expected index"),
                })
                .collect();
            assert_eq!(actual, ids);
            for key in [0, 1, 2, u64::MAX] {
                let span = vm
                    .call_fn(
                        "equal_range",
                        &mut [values.clone(), indices.clone(), Value::U64(key)],
                    )
                    .unwrap_or_else(|e| panic!("keys {data:?}, key {key}: {}", e.display()));
                let mut endpoint = |name: &str| {
                    let Value::U64(i) = vm.call_fn(name, &mut [span.clone()]).unwrap() else {
                        panic!("{name} did not return an index");
                    };
                    usize::try_from(i).unwrap()
                };
                let (lo, hi) = (endpoint("span_lo"), endpoint("span_hi"));

                // Scan the original input, independently of the sorted indices.
                let start = data.iter().filter(|&&x| x < key).count();
                let positions: Vec<_> = (0..n).filter(|&i| data[i] == key).collect();
                assert_eq!(
                    (lo, hi),
                    (start, start + positions.len()),
                    "keys {data:?}, key {key}"
                );
                assert_eq!(
                    &actual[lo..hi],
                    positions.as_slice(),
                    "keys {data:?}, key {key}"
                );
                queries += 1;
            }
        }
    }
    assert_eq!(queries, 1456);
}
