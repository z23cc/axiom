use crate::support;
use axiom::parser::parse_module;
use axiom::runtime::{Interpreter, Value};
use serde_json::Value as Json;
use support::cli;

const SOURCE: &str = include_str!("../examples/stable_indices/argsort.ax");

fn infer(source: &str) -> Json {
    let (stdout, _) = cli(source, &["infer-specs", "--json"], 0);
    serde_json::from_str(&stdout).unwrap()
}

#[test]
fn inferred_program_is_stable_in_both_directions() {
    for descending in [false, true] {
        let source = if descending {
            SOURCE.replace("] < v[", "] > v[")
        } else {
            SOURCE.to_owned()
        };
        let report = infer(&source);
        assert_eq!(report["proven_before"], 0);
        assert_eq!(report["proven_after"], 1, "{report}");
        assert!(
            report["inferred"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["kind"] == "invariant" && r["z3_proven"] == true)
        );
        let written = report["annotated_source"].as_str().unwrap();
        let (json, _) = cli(written, &["check", "--json", "--no-cache"], 0);
        let coverage = &serde_json::from_str::<Json>(&json).unwrap()["proof_coverage"];
        assert_eq!(coverage["proven"], 1);
        assert_eq!(
            coverage["obligations_checked"],
            coverage["obligations_proven"]
        );
        let again = infer(written);
        assert_eq!(again["annotated_source"], written);
        assert_eq!(again["inferred_count"], 0);
        let module=parse_module(&format!("{written}\nfn empty() -> Vec<u64> {{ Vec.new() }}\nfn add(take a: Vec<u64>, x: u64) -> Vec<u64> {{a.push(x); a}}")).unwrap();
        for n in 0..=4usize {
            for mut code in 0..3usize.pow(n as u32) {
                let mut vm = Interpreter::new(&module, 0);
                let mut data = vec![];
                let mut v = vm.call_fn("empty", &mut []).unwrap();
                for _ in 0..n {
                    let x = [0, 1, u64::MAX][code % 3];
                    code /= 3;
                    data.push(x);
                    v = vm.call_fn("add", &mut [v, Value::U64(x)]).unwrap();
                }
                let mut expected: Vec<_> = (0..n).collect();
                expected.sort_by_key(|&i| if descending { !data[i] } else { data[i] });
                for key in [0, n as u64 / 2, u64::MAX] {
                    let Value::VecHandle(id) = vm
                        .call_fn("argsort", &mut [v.clone(), Value::U64(key)])
                        .unwrap_or_else(|e| panic!("{}", e.display()))
                    else {
                        panic!("missing vector")
                    };
                    let got: Vec<_> = vm.world.vecs[id]
                        .iter()
                        .map(|value| match value {
                            Value::U64(x) => usize::try_from(x).unwrap(),
                            _ => panic!("expected index"),
                        })
                        .collect();
                    assert_eq!(got, expected, "keys {data:?}, observer {key}");
                }
            }
        }
    }
}

#[test]
fn incomplete_permutations_and_unstable_ties_publish_nothing() {
    for (from, to) in [
        ("ids.push(next)", "ids.push(0)"),
        ("ids[j] < ids[j - 1]", "ids[j] > ids[j - 1]"),
        ("ids.set(j, t)", "ids.set(j, ids.get(j - 1))"),
        ("decreases { j }", "decreases { i }"),
        ("next += 1", "next += 2"),
        ("ids.get(j));", "ids.get(j + 1));"),
    ] {
        let source = SOURCE.replace(from, to);
        assert_ne!(source, SOURCE);
        let report = infer(&source);
        assert_eq!(report["inferred_count"], 0, "{from}: {report}");
        assert_eq!(report["annotated_source"], source);
    }
}
