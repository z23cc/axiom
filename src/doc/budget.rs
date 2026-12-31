use super::Symbol;
use serde_json::{Value, json};

const LEVELS: [&str; 4] = ["summary", "usage", "detail", "deep"];

/// Estimate one token per UTF-8 byte of compact JSON, including escapes,
/// punctuation, the response envelope and one trailing LF. This conservative
/// bound for byte-based tokenizers is not a model-specific token count.
/// Keep the caller's ranking and fall back to whole lower-level records when
/// necessary. A truncated response may contain no records if none fit.
pub fn context(symbols: &[&Symbol], level: &str, budget: usize) -> Result<Value, String> {
    let requested = LEVELS
        .iter()
        .position(|&name| name == level)
        .ok_or_else(|| {
            format!("unknown context level '{level}', expected summary, usage, detail or deep")
        })?;
    let mut response = json!({
        "schema": "axiom.doc.query.v1",
        "level": level,
        "results": [],
        "truncated": !symbols.is_empty(),
    });
    let minimum = response.to_string().len() + 1;
    let mut remaining = budget.checked_sub(minimum).ok_or_else(|| {
        format!("context budget too small (minimum {minimum} for the JSON envelope)")
    })?;
    let mut results = Vec::new();
    let mut complete = true;
    for (index, symbol) in symbols.iter().enumerate() {
        let mut added = false;
        for depth in (0..=requested).rev() {
            let record = project(symbol, depth);
            let finishes = complete && depth == requested && index + 1 == symbols.len();
            // The final switch from true to false costs one extra byte.
            let cost = record.to_string().len() + usize::from(index > 0) + usize::from(finishes);
            if cost <= remaining {
                remaining -= cost;
                results.push(record);
                complete &= depth == requested;
                added = true;
                break;
            }
        }
        if !added {
            complete = false;
            break;
        }
    }
    response["results"] = Value::Array(results);
    response["truncated"] = Value::Bool(!complete);
    Ok(response)
}

fn project(symbol: &Symbol, depth: usize) -> Value {
    if depth == 3 {
        return json!(symbol);
    }
    let mut record = json!({
        "id": symbol.id,
        "path": symbol.path,
        "kind": symbol.kind,
        "signature": symbol.signature,
        "source": symbol.source,
        "verification": symbol.verification,
    });
    if depth >= 1 {
        record["examples"] = json!(symbol.examples);
        record["metadata"] = json!(symbol.metadata);
    }
    if depth >= 2 {
        record["docs"] = json!(symbol.docs);
        record["visibility"] = json!(symbol.visibility);
    }
    record
}
