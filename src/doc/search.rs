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
            && self.effect.as_ref().is_none_or(|effect| {
                if user_extern { effect == "Ffi" } else { m.effects.contains(effect) }
            })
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
    let mut terms: Vec<_> = words(&query).collect();
    // Keep short API names searchable. In prose, repeated articles should not
    // outweigh a match in the declaration.
    if query.contains(char::is_whitespace) {
        terms.retain(|w| {
            !matches!(
                *w,
                "a" | "an" | "the" | "of" | "to" | "from" | "with" | "and" | "for" | "in" | "by"
            )
        });
    }
    let first = words(&query).next();
    terms.sort_unstable();
    terms.dedup();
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
        let mut score = 0;
        let mut matched = 0;
        let prose = docs.split("```").next().unwrap_or_default();
        for &term in &terms {
            let matches = |w: &str| {
                w == term
                    || (term.len() > 3
                        && (w.strip_suffix('s') == Some(term)
                            || term
                                .strip_suffix("ing")
                                .is_some_and(|stem| w.strip_suffix('e') == Some(stem))))
            };
            score += if words(&name).any(matches) {
                6
            } else if words(&path).any(matches) {
                4
            } else if words(prose).any(matches) || types.iter().any(|ty| words(ty).any(matches)) {
                3
            } else if docs.contains(term)
                || path.contains(term)
                || types.iter().any(|ty| ty.contains(term))
            {
                1
            } else {
                continue;
            };
            matched += 1;
        }
        if query.is_empty() || exact || name == query || score > 0 {
            if words(&name).next() == first && first.is_some() {
                score += 3;
            }
            let rank = (exact, name == query, score, matched);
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
