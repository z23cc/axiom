//! Check one concrete, typed Axiom comparison network.
mod recognize;
mod zero_one;

use axiom::runtime::{Interpreter, Value};
use serde_json::{Value as Json, json};
use std::{env, fs, process::ExitCode};

// Run the actual Axiom statements, independently of the bit-parallel evaluator.
fn execute(source: &str, input: &[u64]) -> Result<Vec<u64>, String> {
    let program = format!(
        "{source}\nfn sample() -> Vec<u64> {{ {input:?} }}
        fn read(v: Vec<u64>, i: u64) -> u64 {{ v[i] }}
        fn size(v: Vec<u64>) -> u64 {{ v.len() }}"
    );
    let mut module = axiom::parser::parse_module(&program).map_err(|e| e.message)?;
    // `v[i]` becomes a call here.
    axiom::mono::specialize_module(&mut module);
    let mut vm = Interpreter::new(&module, 0);
    let mut call = |name: &str, args: &mut [Value]| {
        vm.call_fn(name, args).map_err(|e| e.display().to_string())
    };
    let v = call("sample", &mut [])?;
    let result = call("sort", &mut [v])?;
    if !matches!(call("size", &mut [result.clone()])?, Value::U64(n) if n == input.len() as u64) {
        return Err("unexpected output length".into());
    }
    (0..input.len())
        .map(
            |i| match call("read", &mut [result.clone(), Value::U64(i as u64)])? {
                Value::U64(x) => Ok(x),
                _ => Err("expected u64 output".into()),
            },
        )
        .collect()
}

fn check(source: &str) -> Result<Json, String> {
    let (width, pairs) = recognize::recognize(source)?;
    let witness = zero_one::counterexample(width, &pairs)?;
    let mut report = json!({
        "source_sha256": axiom::sha256::sha256_hex(source.as_bytes()),
        "width": width, "comparators": pairs.len(),
        "permutation": true
    });
    if let Some(input) = witness {
        let output = execute(source, &input)?;
        let mut expected = input.clone();
        for &(i, j) in &pairs {
            if expected[i] > expected[j] {
                expected.swap(i, j);
            }
        }
        if output != expected || output.windows(2).all(|w| w[0] <= w[1]) {
            return Err("counterexample did not reproduce in the interpreter".into());
        }
        report["status"] = json!("counterexample");
        report["input"] = json!(input);
        report["output"] = json!(output);
    } else {
        report["status"] = json!("proven");
        report["binary_inputs"] = json!(1usize << width);
    }
    Ok(report)
}

fn run() -> Result<u8, String> {
    let args: Vec<_> = env::args().skip(1).collect();
    let read = |name: &str| fs::read_to_string(name).map_err(|e| format!("{name}: {e}"));
    let (path, replay) = match args.as_slice() {
        [file] => (file, None),
        [file, flag, replay] if flag == "--replay" => (file, Some(replay)),
        _ => return Err("usage: sort_check FILE.ax [--replay REPORT.json]".into()),
    };
    let report = check(&read(path)?)?;
    if let Some(file) = replay {
        let previous: Json = serde_json::from_str(&read(file)?).map_err(|e| e.to_string())?;
        if previous != report {
            return Err("report does not match recomputed result".into());
        }
    }
    println!("{report}");
    Ok(if report["status"] == "proven" { 0 } else { 2 })
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(reason) => {
            println!("{}", json!({"status":"unsupported","reason":reason}));
            ExitCode::from(3)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUR: &str = include_str!("four.ax");

    #[test]
    fn four_wire_sort_and_each_missing_gate() {
        let report = check(FOUR).unwrap();
        assert_eq!(report["status"], "proven");
        assert_eq!(report["binary_inputs"], 16);
        assert_eq!(report["comparators"], 5);
        let starts: Vec<_> = FOUR.match_indices("    if ").map(|(i, _)| i).collect();
        for start in starts {
            let end = start + FOUR[start..].find("    }\n").unwrap() + 6;
            let mut broken = FOUR.to_string();
            broken.replace_range(start..end, "");
            let failure = check(&broken).unwrap();
            assert_eq!(failure["status"], "counterexample");
            let output: Vec<u64> = serde_json::from_value(failure["output"].clone()).unwrap();
            assert!(output.windows(2).any(|w| w[0] > w[1]));
        }
        assert!(check(&FOUR.replace("v[1] = t", "v[1] = v[0]")).is_err());
    }

    #[test]
    fn interpreter_preserves_multiplicities_including_extreme_values() {
        for mut bits in 0..256 {
            let input = [(); 4].map(|_| {
                let x = [0, 1, 1u64 << 63, u64::MAX][bits % 4];
                bits /= 4;
                x
            });
            let mut expected = input;
            expected.sort();
            assert_eq!(execute(FOUR, &input).unwrap(), expected);
        }
    }
}
