use axiom::infer_specs::infer_specs_source;
use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, Value::U64};

const EXAMPLE: &str = include_str!("../examples/partition/search.ax");
const MAKE: &str = "
fn make(n: u64, a: u64, b: u64, c: u64, d: u64) -> Vec<u64> {
    let mut v: Vec<u64> = [];
    if n > 0 { v.push(a); }
    if n > 1 { v.push(b); }
    if n > 2 { v.push(c); }
    if n > 3 { v.push(d); }
    v
}
";

#[test]
fn local_boundaries_partition_points_and_equal_ranges() {
    let report = infer_specs_source(EXAMPLE).unwrap();
    assert_eq!((report.proven_before, report.proven_after), (0, 4));
    assert!(
        report
            .inferred
            .iter()
            .all(|c| c.kind == "invariant" && c.z3_proven)
    );
    let again = infer_specs_source(&report.annotated_source).unwrap();
    assert!(again.inferred.is_empty());
    assert_eq!(again.annotated_source, report.annotated_source);
    let module = parse_module(&format!("{}{MAKE}", report.annotated_source)).unwrap();

    let mut searches = 0;
    let mut partitioned = 0;
    let mut ranges = 0;
    let mut duplicates = 0;
    for n in 0..=4usize {
        for mut code in 0..3usize.pow(n as u32) {
            let mut data = [0; 4];
            for x in &mut data[..n] {
                *x = [0, 1, u64::MAX][code % 3];
                code /= 3;
            }
            let xs = &data[..n];
            let mut vm = Interpreter::new(&module, 0);
            let mut args = vec![U64(n as u64)];
            args.extend(data.map(U64));
            let v = vm
                .call_fn("make", &mut args)
                .unwrap_or_else(|e| panic!("make {xs:?}: {}", e.display()));
            for key in [0, 1, 2, u64::MAX] {
                let mut search = |name: &str, before: fn(u64, u64) -> bool| {
                    let result = vm
                        .call_fn(name, &mut [v.clone(), U64(key)])
                        .unwrap_or_else(|e| panic!("{name}({xs:?}, {key}): {}", e.display()));
                    let U64(r) = result else {
                        panic!("{name} returned a non-index");
                    };
                    let r = usize::try_from(r).unwrap();
                    let left = |&x: &u64| before(x, key);
                    assert!(r <= n, "{name}({xs:?}, {key}) = {r}");
                    assert!(r == 0 || left(&xs[r - 1]), "{name}({xs:?}, {key}) = {r}");
                    assert!(r == n || !left(&xs[r]), "{name}({xs:?}, {key}) = {r}");
                    searches += 1;

                    // Only use partition_point when no false-to-true transition exists.
                    if xs.windows(2).all(|p| left(&p[0]) || !left(&p[1])) {
                        assert_eq!(r, xs.partition_point(left), "{name}({xs:?}, {key})");
                        partitioned += 1;
                    }
                    r
                };
                let lower = search("lower", |x, k| x < k);
                let upper = search("upper", |x, k| x <= k);
                let lower_desc = search("lower_desc", |x, k| x > k);
                let upper_desc = search("upper_desc", |x, k| x >= k);

                let mut check_range = |lo: usize, hi: usize| {
                    let count = xs.iter().filter(|&&x| x == key).count();
                    assert_eq!(hi, lo + count, "{xs:?}, key {key}");
                    assert!(xs[lo..hi].iter().all(|&x| x == key));
                    ranges += 1;
                    if count > 1 {
                        duplicates += 1;
                    }
                };
                if xs.windows(2).all(|p| p[0] <= p[1]) {
                    check_range(lower, upper);
                }
                if xs.windows(2).all(|p| p[0] >= p[1]) {
                    check_range(lower_desc, upper_desc);
                }
            }
        }
    }
    assert_eq!(
        (searches, partitioned, ranges, duplicates),
        (1936, 1168, 280, 60)
    );
}
