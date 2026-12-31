use crate::doc::Symbol;

pub(super) fn script(symbols: &[Symbol]) -> String {
    let entries: Vec<_> = symbols
        .iter()
        .map(|s| {
            let m = &s.metadata;
            let types: Vec<_> = m
                .parameters
                .iter()
                .chain(&m.fields)
                .map(|p| &p.ty)
                .chain(&m.returns)
                .collect();
            // Keep prose searchable while excluding example setup and fenced code.
            let mut fenced = false;
            let prose = s
                .docs
                .lines()
                .filter(|line| {
                    if line.trim_start().starts_with("```") {
                        fenced = !fenced;
                        return false;
                    }
                    !fenced
                })
                .collect::<Vec<_>>()
                .join(" ");
            serde_json::json!({
                "prose": prose,
                "path": s.path,
                "kind": s.kind,
                "signature": s.signature,
                "types": types,
                "url": super::symbol_url(&s.id),
            })
        })
        .collect();
    let index = serde_json::to_string(&entries).expect("search entries contain only strings");
    format!("{}({index});\n", include_str!("search.js"))
}
