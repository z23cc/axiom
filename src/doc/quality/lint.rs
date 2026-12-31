use super::{Coverage, Finding};
use crate::doc::{diagnostics, Index, Symbol};

pub(super) fn inspect(index: &Index) -> (Coverage, Vec<Finding>) {
    let mut coverage = Coverage::default();
    let mut findings = Vec::new();
    for symbol in index.symbols.iter().filter(|s| s.visibility == "public") {
        coverage.total += 1;
        if symbol.docs.trim().is_empty() {
            findings.push(Finding::new(symbol, diagnostics::DOC_MISSING, None));
        } else {
            coverage.documented += 1;
        }

        let mut has_example = false;
        for example in symbol.examples.iter().filter(|e| e.language == "axiom") {
            if example.code.trim().is_empty() {
                findings.push(Finding::new(
                    symbol,
                    diagnostics::DOC_EMPTY_EXAMPLE,
                    Some(format!("Empty Axiom example at line {}.", example.line)),
                ));
            } else {
                has_example = true;
            }
        }

        if matches!(symbol.kind.as_str(), "fn" | "extern" | "method") {
            coverage.callable += 1;
            if has_example {
                coverage.with_examples += 1;
            } else {
                findings.push(Finding::new(symbol, diagnostics::DOC_NO_EXAMPLE, None));
            }
            check_params(symbol, &mut findings);
        }
    }
    (coverage, findings)
}

// Match the collector's triple-backtick fences. Only line-leading @param
// tags count. Names may be backtick-quoted and followed by a colon.
fn check_params(symbol: &Symbol, findings: &mut Vec<Finding>) {
    let mut lines = symbol.docs.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if line.starts_with("```") {
            lines.by_ref().find(|line| *line == "```");
            continue;
        }
        let mut words = line.split_whitespace();
        if words.next() != Some("@param") {
            continue;
        }
        let Some(token) = words.next() else { continue };
        let name = token.trim_end_matches(':').trim_matches('`');
        if !name.is_empty() && !symbol.metadata.parameters.iter().any(|p| p.name == name) {
            findings.push(Finding::new(
                symbol,
                diagnostics::DOC_UNKNOWN_PARAM,
                Some(format!("@param refers to unknown parameter '{name}'.")),
            ));
        }
    }
}
