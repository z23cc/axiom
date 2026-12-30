//! The CLI and MCP use the same input validation and sample ordering.
use super::*;
use crate::runtime::interpreter::live::{self, Entry, Sample};
use crate::runtime::Value;

const MAX_SAMPLES: usize = 16;

/// Named arguments avoid wrapping negatives into u64 or silently casting
/// oversized integers via a floating-point JSON representation.
fn argument(m: &Module, ty: &TypeExpr, raw: &json::Value) -> Option<Value> {
    use json::Value as J;
    match (ty, raw) {
        (TypeExpr::U64, J::Number(n)) => n.parse().ok().map(Value::U64),
        (TypeExpr::I64, J::Number(n)) => n.parse().ok().map(Value::I64),
        (TypeExpr::F64, J::Number(n)) => n
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(Value::F64),
        (TypeExpr::Bool, J::Bool(b)) => Some(Value::Bool(*b)),
        (TypeExpr::Str, J::String(s)) if s.len() <= 4096 => Some(Value::Str(s.as_str().into())),
        (TypeExpr::Unit, J::Null) => Some(Value::Unit),
        (TypeExpr::Named(name), J::Object(map)) => {
            let def = m.items.iter().find_map(|item| match item {
                Item::Struct(s) if &s.name == name && s.fields.len() == map.len() => Some(s),
                _ => None,
            })?;
            let fields = def
                .fields
                .iter()
                .map(|field| {
                    let value = argument(m, &field.ty, map.get(&field.name)?)?;
                    Some((field.name.clone(), value))
                })
                .collect::<Option<_>>()?;
            Some(Value::Struct(name.clone(), fields))
        }
        _ => None,
    }
}

pub(crate) fn samples(
    m: &Module,
    check: &CheckResult,
    live: bool,
    name: Option<&str>,
    inputs: Option<&json::Value>,
) -> Result<Option<Vec<Sample>>, String> {
    if !live && name.is_none() && inputs.is_none() {
        return Ok(None);
    }
    if check.has_errors() {
        return Err("fix Tier 0 errors before running live holes".into());
    }
    let mut entries = Vec::new();
    match (name, inputs) {
        (None, None) => {
            for item in &m.items {
                if let Item::Test(t) = item {
                    entries.push(Entry::Test(t));
                }
            }
            if entries.is_empty() || entries.len() > MAX_SAMPLES {
                return Err(format!(
                    "live holes need 1..={MAX_SAMPLES} tests or explicit fn and inputs"
                ));
            }
        }
        (Some(name), Some(json::Value::Array(rows))) => {
            let f = m
                .items
                .iter()
                .find_map(|item| match item {
                    Item::Fn(f) if f.name == name && f.type_params.is_empty() => Some(f),
                    _ => None,
                })
                .ok_or_else(|| format!("expected a non-generic function, got `{name}`"))?;
            if rows.is_empty() || rows.len() > MAX_SAMPLES {
                return Err(format!("provide 1..={MAX_SAMPLES} input objects"));
            }
            for (i, row) in rows.iter().enumerate() {
                if !matches!(row, json::Value::Object(map) if map.len() == f.params.len()) {
                    return Err(format!(
                        "inputs[{i}] needs exactly {} named arguments",
                        f.params.len()
                    ));
                }
                let mut args = Vec::with_capacity(f.params.len());
                for p in &f.params {
                    let value = row
                        .get(&p.name)
                        .and_then(|v| argument(m, &p.ty, v))
                        .ok_or_else(|| {
                            format!(
                                "inputs[{i}].{} needs a supported value of type {}",
                                p.name,
                                p.ty.display()
                            )
                        })?;
                    args.push(value);
                }
                entries.push(Entry::Function(name, args));
            }
        }
        _ => {
            return Err(
                "provide both fn and inputs (a JSON array of named argument objects)".into(),
            )
        }
    }
    Ok(Some(live::run(m, &check.holes, entries)))
}

pub(crate) fn render(holes: &[TypedHoleInfo], samples: Option<&[Sample]>) -> String {
    let items: Vec<String> = holes.iter().map(hole_to_json).collect();
    let extra = match samples {
        Some(runs) => format!(",\n  \"samples\": {}", serde_json::to_string(runs).unwrap()),
        None => String::new(),
    };
    format!(
        "{{\n  \"typed_holes\": {}{extra}\n}}",
        json::raw_array(&items)
    )
}

pub(crate) fn print_samples(samples: &[Sample]) {
    for (i, run) in samples.iter().enumerate() {
        println!("sample {} `{}` — {}", i + 1, run.entry, run.status);
        if let Some(hit) = &run.hit {
            let stack: Vec<_> = hit
                .stack
                .iter()
                .map(|f| format!("{}#{}", f.name, f.call))
                .collect();
            println!(
                "  ?{} ({}:{}) via {}",
                hit.id,
                hit.line,
                hit.col,
                stack.join(" -> ")
            );
            if hit.path_truncated {
                println!("  ... earlier conditions omitted");
            }
            for d in &hit.path {
                println!(
                    "  {}#{} {} => {}",
                    d.frame.name, d.frame.call, d.condition, d.taken
                );
            }
            for (k, v) in &hit.values {
                println!("  {k} = {v}");
            }
        }
        if let Some(fault) = &run.fault {
            println!("  {fault}");
        }
    }
}

pub(super) fn mcp(args: &json::Value, source: &str) -> Result<String, String> {
    let m = parse_module(source).map_err(|e| e.message)?;
    let check = check_module(&m);
    if check.stopped {
        return Err("typed holes are unavailable until Tier 0 errors are fixed".into());
    }
    let name = match args.get("fn") {
        None => None,
        Some(json::Value::String(name)) => Some(name.as_str()),
        _ => return Err("fn must be a string".into()),
    };
    let inputs = args.get("inputs");
    let live = match args.get("live") {
        None => false,
        Some(json::Value::Bool(false)) if inputs.is_some() || name.is_some() => {
            return Err("live=false conflicts with fn or inputs".into());
        }
        Some(json::Value::Bool(b)) => *b,
        _ => return Err("live must be a boolean".into()),
    };
    let runs = samples(&m, &check, live, name, inputs)?;
    Ok(render(&check.holes, runs.as_deref()))
}
