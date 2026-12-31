//! MCP discovery and report selection. CLI reports remain complete.
use crate::json as wire;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const CORE: &[&str] = &[
    "axiom_check",
    "axiom_test",
    "axiom_impact",
    "axiom_patch",
    "axiom_prove",
    "axiom_definition",
    "axiom_references",
    "axiom_doc_search",
    "axiom_slice",
];

pub(super) fn session(tools: &[Value]) -> (Value, BTreeMap<String, wire::Value>) {
    // Advertise shared keys once, but validate each call against its own exact schema.
    let mut schemas = BTreeMap::new();
    let mut fields = json!({});
    for tool in tools {
        let op = tool["name"]
            .as_str()
            .unwrap()
            .strip_prefix("axiom_session_")
            .unwrap();
        let mut schema = tool["inputSchema"].clone();
        for (key, value) in schema["properties"].as_object().unwrap() {
            fields[key] = value.clone();
        }
        schema["properties"]["op"] = json!({"type":"string"});
        schemas.insert(op.to_owned(), wire::parse(&schema.to_string()).unwrap());
    }
    fields["op"] = json!({"type":"string","enum":schemas.keys().collect::<Vec<_>>()});
    let tool = json!({
        "name":"axiom_session",
        "description":"Open with source or open_workspace with root. Begin a named session, patch or batch edits, preview, commit, then flush to disk. For batch edits supply edits with fn_name and code. Use --allow-tests for test and edit_and_verify.",
        "inputSchema":{"type":"object","properties":fields,"required":["op"],"additionalProperties":false}
    });
    (tool, schemas)
}

pub(super) fn options(tool: &mut Value) {
    if !matches!(
        tool["name"].as_str(),
        Some("axiom_check" | "axiom_test" | "axiom_impact")
    ) {
        return;
    }
    let fields = &mut tool["inputSchema"]["properties"];
    fields["compact"] = json!({"type":"boolean","default":true,"description":"Return issues and affected items. Set false for the complete report."});
    fields["only_errors"] = json!({"type":"boolean","default":false});
    fields["focus_symbols"] = json!({"type":"array","items":{"type":"string"}});
    fields["max_items"] = json!({"type":"integer","minimum":1,"description":"Shared detail row budget. Defaults to 50 in compact mode."});
}

fn symbol(row: &Value) -> Option<&str> {
    if let Some(text) = row.as_str() {
        return Some(
            text.strip_prefix("test `")
                .and_then(|s| s.split_once("` failed: "))
                .map_or(text, |(name, _)| name),
        );
    }
    ["symbol", "fn", "name", "function"]
        .iter()
        .find_map(|key| row[key].as_str())
}

pub(super) fn filter(args: &wire::Value, text: String) -> Result<String, String> {
    let compact = args.get("compact") != Some(&wire::Value::Bool(false));
    let errors = args.get("only_errors") == Some(&wire::Value::Bool(true));
    let mut focus: BTreeSet<String> = args
        .get("focus_symbols")
        .and_then(wire::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(wire::Value::as_str)
        .map(str::to_owned)
        .collect();
    let limit = args.get("max_items").and_then(wire::Value::as_u64);
    if !compact && !errors && focus.is_empty() && limit.is_none() {
        return Ok(text);
    }
    let mut remaining = limit.unwrap_or(if compact { 50 } else { u64::MAX });
    let mut report: serde_json::Map<String, Value> =
        serde_json::from_str(&text).map_err(|err| err.to_string())?;
    // Resolve only hashes present in this report. A stale proof ID must not select
    // a newer implementation, even though graph and recheck rows omit the hash.
    if let Some(module) = report
        .get("module")
        .and_then(Value::as_str)
        .filter(|_| !focus.is_empty())
    {
        let prefix = format!("{module}.");
        let proofs = report.get("tier1_verifications").and_then(Value::as_array);
        let exact = proofs
            .into_iter()
            .flatten()
            .filter_map(symbol)
            .filter(|id| focus.contains(*id))
            .filter_map(|id| id.split_once('#').map(|(name, _)| name));
        let locals: Vec<_> = focus
            .iter()
            .map(String::as_str)
            .chain(exact)
            .filter_map(|name| name.strip_prefix(&prefix))
            .map(str::to_owned)
            .collect();
        focus.extend(locals);
    }
    if compact || errors {
        for key in [
            "root",
            "files_scanned",
            "repo_total_symbols",
            "repo_tokens_est",
            "impact_tokens_est",
            "token_savings_pct",
            "passed",
        ] {
            report.remove(key);
        }
        if errors || focus.is_empty() {
            report.remove("symbols");
        }
    }
    if errors {
        if report.contains_key("found") {
            report.retain(|k, _| matches!(k.as_str(), "symbol" | "found"));
        }
        for key in ["without_a_check", "typed_holes", "contract_strength"] {
            report.remove(key);
        }
    }
    let mut omitted = 0;
    // Failures consume the budget before successful focused rows or graph details.
    for key in [
        "tier0_diagnostics",
        "tier1_verifications",
        "proof_rechecks",
        "typed_holes",
        "contract_strength",
        "symbols",
        "failures",
        "without_a_check",
        "direct_callers",
        "transitive_callers",
        "affected_contracts",
        "affected_tests",
        "affected_files",
        "affected_capabilities",
    ] {
        let Some(rows) = report.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        rows.retain(|row| {
            let focused = !focus.is_empty()
                && symbol(row).is_some_and(|name| {
                    let bare = name.split('#').next().unwrap_or(name);
                    focus.contains(name)
                        || focus.contains(bare)
                        || (key == "tier1_verifications"
                            && bare
                                .split_once('.')
                                .is_some_and(|(_, local)| focus.contains(local)))
                });
            if !focus.is_empty() && !focused {
                return false;
            }
            if errors || (compact && !focused) {
                match key {
                    "tier0_diagnostics" if errors && row["severity"] != "ERROR" => return false,
                    "tier1_verifications"
                        if row["status"] != "PROOF_FAILED"
                            && (errors || row["status"] != "FALLBACK_SIM") =>
                    {
                        return false;
                    }
                    "proof_rechecks" if row["result"] != "CONTRADICTS" => return false,
                    _ => (),
                }
            }
            if remaining == 0 {
                omitted += 1;
                return false;
            }
            remaining -= 1;
            true
        });
    }
    if omitted > 0 {
        report.insert("truncated".into(), json!(true));
        report.insert("omitted".into(), json!(omitted));
    }
    Ok(Value::Object(report).to_string())
}
