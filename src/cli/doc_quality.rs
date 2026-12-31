use crate::doc::{diagnostics, quality, Index};
use serde_json::json;
use std::path::Path;

pub(super) fn explain(args: &[String], json: bool) -> Result<bool, String> {
    let schema = diagnostics::SCHEMA;
    if args.iter().any(|s| s == "--list") {
        if json {
            let entries: Vec<_> = diagnostics::catalog().collect();
            println!("{}", json!({"schema":schema, "diagnostics":entries}));
        } else {
            for entry in diagnostics::catalog() {
                println!("{}  {}", entry.id, entry.summary);
            }
        }
        return Ok(true);
    }
    let id = &args[0];
    // Existing paths, including uppercase directory names, keep performance analysis.
    if !args.iter().any(|s| s == "--diagnostic")
        && (Path::new(id).exists()
            || !id
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
    {
        return Ok(false);
    }
    let Some(entry) = diagnostics::lookup(id) else {
        let error =
            format!("unknown diagnostic '{id}'. Use axiom explain --list to see available IDs");
        if json {
            println!("{}", json!({"schema":schema,"id":id,"error":error}));
        }
        return Err(error);
    };
    if json {
        println!(
            "{}",
            json!({"schema":schema, "id":entry.id, "summary":entry.summary, "fix":entry.fix})
        );
    } else {
        println!("{}  {}\nFix: {}", entry.id, entry.summary, entry.fix);
    }
    Ok(true)
}

fn report(action: &str, path: &str, options: &[String]) -> Result<quality::Report, String> {
    let current =
        super::doc_query::load((path != "--stdlib").then(|| Path::new(path)), true, false)?;
    let baseline = super::flag_val(options, "--baseline")
        .map(|file| {
            let bytes = std::fs::read(&file).map_err(|e| format!("{file}: {e}"))?;
            serde_json::from_slice::<Index>(&bytes).map_err(|e| format!("{file}: {e}"))
        })
        .transpose()?;
    quality::inspect(&current, action, baseline.as_ref())
}

pub(super) fn run(action: &str, path: &str, options: &[String]) -> Result<(), String> {
    let json = options.iter().any(|s| s == "--json");
    let report = report(action, path, options).inspect_err(|error| {
        if json {
            println!(
                "{}",
                json!({"schema":quality::SCHEMA,"action":action,"error":error})
            );
        }
    })?;
    if json {
        println!(
            "{}",
            serde_json::to_string(&report).map_err(|e| e.to_string())?
        );
    } else {
        let c = &report.coverage;
        println!(
            "Documented {}/{} public symbols. Examples for {}/{} callables.",
            c.documented, c.total, c.with_examples, c.callable
        );
        for finding in &report.findings {
            let pos = &finding.source;
            println!(
                "{}:{}:{} [{}] {}: {}\n  Fix: {}",
                pos.file,
                pos.line,
                pos.column,
                finding.code,
                finding.path,
                finding.message,
                finding.fix
            );
        }
    }
    if report.fails() {
        return Err(format!(
            "doc {action}: {} finding(s)",
            report.findings.len()
        ));
    }
    Ok(())
}
