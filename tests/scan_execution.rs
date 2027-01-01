use crate::support::changed;
use Value::U64;
use axiom::infer_specs::infer_specs_source;
use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, Value};

const EXAMPLE: &str = include_str!("../examples/vector_scans/scans.ax");

#[test]
fn every_short_scan_matches_rust_including_ties_and_out_of_range_observers() {
    let report = infer_specs_source(EXAMPLE).unwrap();
    assert_eq!((report.proven_before, report.proven_after), (0, 5));
    assert!(
        report
            .inferred
            .iter()
            .all(|c| c.kind == "invariant" && c.z3_proven)
    );
    let again = infer_specs_source(&report.annotated_source).unwrap();
    assert_eq!(again.annotated_source, report.annotated_source);
    assert!(again.inferred.is_empty());
    let source = format!(
        "{}\n{}",
        report.annotated_source,
        r#"
fn make(n: u64, a: u64, b: u64, c: u64, d: u64) -> Vec<u64> {
    let mut v: Vec<u64> = [];
    if n > 0 { v.push(a); }
    if n > 1 { v.push(b); }
    if n > 2 { v.push(c); }
    if n > 3 { v.push(d); }
    v
}
fn read(v: Vec<u64>, i: u64) -> u64 { v[i] }
fn size(v: Vec<u64>) -> u64 { v.len() }
"#
    );
    let module = parse_module(&source).unwrap();
    let mut cases = 0;
    for n in 0..=4usize {
        for mut code in 0..3usize.pow(n as u32) {
            let mut data = [0; 4];
            for x in &mut data[..n] {
                *x = [0, 1, u64::MAX][code % 3];
                code /= 3;
            }
            let xs = &data[..n];
            let max = xs.iter().copied().max().unwrap_or(0);
            let first = xs.iter().position(|&x| x == max);
            let inversion = xs.windows(2).position(|p| p[0] > p[1]).map_or(n, |i| i + 1);
            let mut vm = Interpreter::new(&module, 0);
            let mut call = |name: &str, args: &mut [Value]| {
                vm.call_fn(name, args)
                    .unwrap_or_else(|e| panic!("{name} on {xs:?}: {}", e.display()))
            };
            let mut args = vec![U64(n as u64)];
            args.extend(data.map(U64));
            let v = call("make", &mut args);
            for k in (0..=n as u64).chain([u64::MAX]) {
                let scan = &mut [v.clone(), U64(k)];
                assert_eq!(call("maximum", scan), U64(max));
                if let Some(pos) = first {
                    assert_eq!(call("argmax", scan), U64(pos as u64));
                    assert_eq!(call("inversion", scan), U64(inversion as u64));
                }
                for needle in [0, 1, 2, u64::MAX] {
                    let pos = xs.iter().position(|&x| x == needle).unwrap_or(n);
                    assert_eq!(
                        call("locate", &mut [v.clone(), U64(needle), U64(k)]),
                        U64(pos as u64)
                    );
                }
                let copy = call("copy", scan);
                assert_eq!(call("size", &mut [copy.clone()]), U64(n as u64));
                for (i, &x) in xs.iter().enumerate() {
                    assert_eq!(call("read", &mut [copy.clone(), U64(i as u64)]), U64(x));
                }
            }
            cases += 1;
        }
    }
    assert_eq!(cases, 121);
}

#[test]
fn last_maximum_is_not_a_first_maximum() {
    let wrong = changed(EXAMPLE, "v[i] > v[best]", "v[i] >= v[best]");
    let report = infer_specs_source(&wrong).unwrap();
    assert_eq!(report.proven_after, 4);
    assert!(!report.inferred.iter().any(|c| c.fn_name == "argmax"));
}
