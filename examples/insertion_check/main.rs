//! A source-restricted induction rule for adjacent insertion sort.
mod recognize;
mod stability;

use axiom::{
    acp::analyze_source, ast::BinOp, infer_specs::infer_specs_source, sha256::sha256_hex,
    smt::VerifyStatus,
};
use serde_json::{Value, json};
use std::{env, fs, process::ExitCode};

const INDUCTION: &str = include_str!("induction.ax");

fn specialize(op: BinOp) -> String {
    // Reverse only comparisons between elements, never index bounds.
    let order = if matches!(op, BinOp::Lt | BinOp::Le) {
        ">="
    } else {
        "<="
    };
    INDUCTION
        .replace(") <= ", &format!(") {order} "))
        .replace(") > v.get(", &format!(") {} v.get(", op.as_str()))
}

fn verify(program: &str, names: &[&str]) -> Result<Value, String> {
    let analysis = analyze_source(program).map_err(|_| "cannot analyze proof input")?;
    if analysis.tier0.has_errors() || analysis.tier1.len() != names.len() {
        return Err("unexpected verification unit".into());
    }
    let mut checks = serde_json::Map::new();
    for name in names {
        let f = analysis
            .tier1
            .iter()
            .find(|f| f.fn_name == *name)
            .ok_or_else(|| format!("missing {name}"))?;
        if f.status != VerifyStatus::Proven
            || f.obligations_checked == 0
            || f.obligations_proven != f.obligations_checked
        {
            return Err(format!("{name}: {:?}", f.status));
        }
        checks.insert(name.to_string(), json!(f.obligations_proven));
    }
    Ok(Value::Object(checks))
}

fn prove(source: &str) -> Result<Value, String> {
    let op = recognize::recognize(source)?;
    let order = if matches!(op, BinOp::Gt | BinOp::Ge) {
        "ascending"
    } else {
        "descending"
    };
    let stability = stability::check(op)?;
    let inferred = infer_specs_source(source).map_err(|_| "bounds inference failed")?;
    if inferred
        .inferred
        .iter()
        .any(|c| c.kind != "invariant" || !c.z3_proven)
    {
        return Err("unexpected edit during bounds inference".into());
    }
    let annotated = inferred.annotated_source;
    let bounds = verify(&annotated, &["sort"])?;
    let induction = specialize(op);
    let cases = verify(
        &induction,
        &["initial", "enter", "shift", "advance", "finish"],
    )?;
    let count = |checks: &Value| {
        checks
            .as_object()
            .unwrap()
            .values()
            .map(|n| n.as_u64().unwrap())
            .sum::<u64>()
    };
    Ok(
        json!({"status":"proven","source_sha256":sha256_hex(source.as_bytes()),
        "order":order,"stability":stability,"comparison":op.as_str(),"obligations":count(&cases)+count(&bounds),
        "bounds":bounds,"induction":cases,"annotated_source":annotated,"induction_source":induction}),
    )
}

fn run() -> Result<Value, String> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [path] = args.as_slice() else {
        return Err("usage: insertion_check FILE.ax".into());
    };
    prove(&fs::read_to_string(path).map_err(|e| e.to_string())?)
}

fn main() -> ExitCode {
    match run() {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            println!("{}", json!({"status":"unsupported","reason":reason}));
            ExitCode::from(3)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_orders_and_both_tie_rules_have_complete_proofs() {
        let source = include_str!("sort.ax");
        for op in [">", ">=", "<", "<="] {
            let input = source.replace(") > v.get(", &format!(") {op} v.get("));
            let report = prove(&input).unwrap();
            assert_eq!(report["comparison"], op);
            let stable = &report["stability"];
            if op.ends_with('=') {
                assert_eq!(stable["status"], "counterexample");
                assert_eq!(stable["witness"]["after"], json!([1, 0]));
            } else {
                assert_eq!(stable["status"], "proven");
                assert!(stable["obligations"].as_u64().unwrap() > 0);
                assert!(stable["witness"].is_null());
            }
            let relation = if op.starts_with('<') { ">=" } else { "<=" };
            let proof = report["induction_source"].as_str().unwrap();
            for receiver in ["v", "r"] {
                assert!(proof.contains(&format!(
                    "{receiver}.get(k - 1) {relation} {receiver}.get(k)"
                )));
            }
            assert_eq!(report["induction"].as_object().unwrap().len(), 5);
            assert!(
                report["induction_source"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("v.get(j - 1) {op} v.get(j)"))
            );
        }
    }
}
