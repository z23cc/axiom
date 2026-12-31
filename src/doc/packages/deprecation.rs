use serde_json::{json, Value};

pub(super) fn reason(docs: &str) -> Option<String> {
    let mut fence: Option<(char, usize)> = None;
    for line in docs.lines().map(str::trim) {
        if let Some((marker, width)) = fence {
            if line.len() >= width && line.trim_start_matches(marker).is_empty() {
                fence = None;
            }
            continue;
        }
        if let Some(marker @ ('`' | '~')) = line.chars().next() {
            let rest = line.trim_start_matches(marker);
            let width = line.len() - rest.len();
            if width >= 3 && (marker == '~' || !rest.contains('`')) {
                fence = Some((marker, width));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("@deprecated") {
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                return Some(rest.trim_start().to_owned());
            }
        }
    }
    None
}

pub(super) fn list(index: &crate::doc::Index) -> Vec<Value> {
    let mut entries: Vec<_> = index
        .symbols
        .iter()
        .filter_map(|symbol| reason(&symbol.docs).map(|reason| (symbol, reason)))
        .collect();
    entries.sort_by(|(a, _), (b, _)| a.id.cmp(&b.id));
    entries
        .into_iter()
        .map(|(symbol, reason)| {
            json!({
                "id": symbol.id,
                "path": symbol.path,
                "reason": reason,
            })
        })
        .collect()
}
