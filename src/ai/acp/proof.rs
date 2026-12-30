//! Source-only requests. Evidence export needs external checkers and stays in the CLI.
use crate::{check, json::Value, smt};
use serde_json::json;

pub(super) fn call(tool: &str, args: &Value) -> Result<serde_json::Value, String> {
    let prove = tool == "axiom_prove";
    let string = |key| {
        args.get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("expected string argument: {key}"))
    };
    let source = string("source")?;
    let module = super::linked(source)?;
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
    let ni = args.get("noninterference") == Some(&Value::Bool(true));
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
