//! Structured filters and relevance ordering over a documentation index.
use super::Symbol;
use std::cmp::Reverse;

#[derive(Default)]
pub struct Filter {
    pub kind: Option<String>,
    pub returns: Option<String>,
    pub effect: Option<String>,
    pub input: Option<String>,
    pub module: Option<String>,
    pub pure: bool,
}

impl Filter {
    fn matches(&self, symbol: &Symbol) -> bool {
        let m = &symbol.metadata;
        // User extern calls require Ffi even when the declaration omits uses.
        let user_extern = symbol.kind == "extern"
            && !std::path::Path::new(&symbol.source.file).starts_with("<stdlib>");
        self.kind.as_ref().is_none_or(|k| k == &symbol.kind)
            && self.module.as_ref().is_none_or(|name| name == &symbol.module)
            && self.returns.as_ref().is_none_or(|ty| m.returns.as_ref() == Some(ty))
            && self.input.as_ref().is_none_or(|ty| m.parameters.iter().any(|p| &p.ty == ty))
            && self.effect.as_ref().is_none_or(|effect| if user_extern {effect=="Ffi"} else {m.effects.contains(effect)})
            // Only callable declarations have a return type.
            && (!self.pure || (m.returns.is_some() && !user_extern && m.effects.is_empty()))
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

pub fn search<'a>(symbols: &'a [Symbol], query: &str, filter: &Filter) -> Vec<&'a Symbol> {
    let query = query.trim().to_lowercase();
    let terms: Vec<_> = words(&query).collect();
    let mut hits = Vec::new();
    for s in symbols.iter().filter(|s| filter.matches(s)) {
        let path = s.path.to_lowercase();
        let name = s.name.to_lowercase();
        let exact = path == query || s.id.eq_ignore_ascii_case(&query);
        let docs = s.docs.to_lowercase();
        let types: Vec<_> = s
            .metadata
            .parameters
            .iter()
            .map(|p| &p.ty)
            .chain(&s.metadata.returns)
            .map(|ty| ty.to_lowercase())
            .collect();
        let mut coverage = 0;
        let mut score = 0;
        for term in &terms {
            let weight = if words(&name).any(|w| w == *term) {
                8
            } else if words(&path).any(|w| w == *term) {
                4
            } else if types.iter().any(|ty| words(ty).any(|w| w == *term)) {
                3
            } else if words(&docs).any(|w| w == *term) {
                2
            } else if path.contains(term) || types.iter().any(|ty| ty.contains(term)) {
                1
            } else {
                continue;
            };
            coverage += 1;
            score += weight;
        }
        if query.is_empty() || exact || coverage > 0 {
            // Prefer the verb in the leaf name over incidental mentions in prose.
            let intent = terms
                .first()
                .is_some_and(|verb| words(&name).next() == Some(verb));
            let rank = (exact, name == query, coverage, intent, score);
            hits.push((Reverse(rank), s));
        }
    }
    hits.sort_unstable_by_key(|(rank, s)| (*rank, &s.path, s.kind == "impl", &s.id));
    hits.into_iter().map(|(_, s)| s).collect()
}

pub fn resolve<'a>(symbols: &'a [Symbol], key: &str) -> Result<&'a Symbol, String> {
    let key = key.trim();
    let mut matches: Vec<_> = symbols
        .iter()
        .filter(|s| s.path == key || s.id == key)
        .collect();
    if matches.is_empty() && !key.is_empty() {
        matches.extend(symbols.iter().filter(|s| {
            s.name == key
                || s.path
                    .rsplit_once("::")
                    .is_some_and(|(_, local)| local == key)
        }));
    }
    // A type and its inherent impl share a path. Impl blocks remain addressable by ID.
    if matches.iter().any(|s| s.kind != "impl") {
        matches.retain(|s| s.kind != "impl");
    }
    match matches.as_slice() {
        [] => Err(format!("symbol not found: {key}")),
        [symbol] => Ok(symbol),
        _ => {
            matches.sort_unstable_by_key(|s| (&s.path, &s.id));
            let choices = matches
                .iter()
                .map(|s| format!("{} ({})", s.path, s.id))
                .collect::<Vec<_>>();
            Err(format!("ambiguous symbol {key}: {}", choices.join(", ")))
        }
    }
}
