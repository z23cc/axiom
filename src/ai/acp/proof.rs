//! Source-only requests. Evidence export needs external checkers and stays in the CLI.
use crate::{check, json::Value, parser::parse_module, smt};
use serde_json::json;

pub(super) fn call(tool: &str, args: &Value) -> Result<serde_json::Value, String> {
    let Value::Object(fields) = args else {
        return Err("expected arguments".into());
    };
    let prove = tool == "axiom_prove";
    for key in fields.keys() {
        match key.as_str() {
            "source" => (),
            "fn" | "noninterference" if prove => (),
            "alethe" => return Err("--alethe NEW_DIR is CLI-only".into()),
            _ => return Err(format!("unsupported argument: {key}")),
        }
    }
    let string = |key| {
        args.get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("expected string argument: {key}"))
    };
    let source = string("source")?;
    let module = parse_module(source).map_err(|e| e.message)?;
    let report = check::check_module(&module);
    if let Some(d) = report.diagnostics.iter().find(|d| d.severity == "ERROR") {
        return Err(format!("{}: {}", d.code, d.message));
    }
    if report.stopped || !report.holes.is_empty() {
        return Err("expected a complete, well-typed module".into());
    }
    if !prove {
        return serde_json::to_value(check::capture_report(&module)).map_err(|e| e.to_string());
    }
    let name = string("fn")?;
    let ni = match args.get("noninterference") {
        Some(Value::Bool(b)) => *b,
        None => false,
        _ => return Err("expected boolean noninterference".into()),
    };
    let (result, _) = smt::proof::run(&module, name, ni, false)?;
    let property = if ni {
        "public_return_independence"
    } else {
        "tier1"
    };
    if result.status != smt::VerifyStatus::Proven || result.obligations_checked == 0 {
        let reason = result
            .counterexample
            .map(|c| c.fault)
            .or(result.note)
            .unwrap_or_default();
        return Err(format!(
            "{name}: {property} {}: {reason}",
            result.status.as_str()
        ));
    }
    Ok(
        json!({"function":name,"property":property,"status":"PROVEN","obligations":result.obligations_checked}),
    )
}
