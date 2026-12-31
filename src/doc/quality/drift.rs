use super::Finding;
use crate::doc::{diagnostics, Index, Symbol, SCHEMA};
use std::collections::BTreeMap;

pub(super) fn compare(current: &Index, baseline: &Index) -> Result<Vec<Finding>, String> {
    let mut previous = baseline_symbols(baseline)?;
    let mut findings = Vec::new();
    for symbol in current.symbols.iter().filter(|s| s.visibility == "public") {
        let Some(old) = previous.remove(symbol.id.as_str()) else {
            findings.push(Finding::new(symbol, diagnostics::DOC_ADDED, None));
            continue;
        };
        let fields = changed_fields(symbol, old)?;
        if !fields.is_empty() {
            let fields = fields.join(", ");
            findings.push(Finding::new(
                symbol,
                diagnostics::DOC_CHANGED,
                Some(format!("Public API changed: {fields}")),
            ));
        }
    }
    for old in previous.into_values() {
        findings.push(Finding::new(old, diagnostics::DOC_REMOVED, None));
    }
    Ok(findings)
}

fn baseline_symbols(baseline: &Index) -> Result<BTreeMap<&str, &Symbol>, String> {
    if baseline.schema != SCHEMA {
        return Err(format!(
            "invalid baseline schema {:?}, expected {SCHEMA}",
            baseline.schema
        ));
    }
    let mut symbols = BTreeMap::new();
    for symbol in &baseline.symbols {
        let id = symbol.id.as_str();
        if id.trim().is_empty() {
            return Err("empty documentation id in baseline".into());
        }
        if symbols.insert(id, symbol).is_some() {
            return Err(format!("duplicate documentation id in baseline: {id}"));
        }
        if !matches!(symbol.visibility.as_str(), "public" | "private") {
            return Err(format!("invalid baseline visibility for {id}"));
        }
        if symbol.source.line == 0
            || symbol.source.column == 0
            || symbol.examples.iter().any(|e| e.line == 0)
        {
            return Err(format!(
                "baseline line and column numbers must be positive for {id}"
            ));
        }
    }
    symbols.retain(|_, symbol| symbol.visibility == "public");
    Ok(symbols)
}

fn changed_fields(current: &Symbol, old: &Symbol) -> Result<Vec<String>, String> {
    let mut fields = Vec::new();
    for (field, changed) in [
        ("module", current.module != old.module),
        ("name", current.name != old.name),
        ("path", current.path != old.path),
        ("parent", current.parent != old.parent),
        ("kind", current.kind != old.kind),
        ("signature", current.signature != old.signature),
        ("docs", current.docs != old.docs),
    ] {
        if changed {
            fields.push(field.to_owned());
        }
    }
    // Example line numbers move with the declaration.
    fn examples(e: &crate::doc::Example) -> (&str, &str) {
        (&e.language, &e.code)
    }
    if current
        .examples
        .iter()
        .map(examples)
        .ne(old.examples.iter().map(examples))
    {
        fields.push("examples".into());
    }
    let metadata = |s: &Symbol| serde_json::to_value(&s.metadata).map_err(|e| e.to_string());
    let previous = metadata(old)?;
    if let serde_json::Value::Object(values) = metadata(current)? {
        for (key, value) in values {
            if previous.get(&key) != Some(&value) {
                fields.push(format!("metadata.{key}"));
            }
        }
    }
    Ok(fields)
}
