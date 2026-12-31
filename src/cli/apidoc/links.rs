use super::{module_url, symbol_url};
use crate::doc::{collect::anchor, Symbol};
use std::collections::{BTreeMap, BTreeSet};

struct Entry {
    module: String,
    id: String,
    is_impl: bool,
}

#[derive(Default)]
pub(super) struct Links {
    entries: Vec<Entry>,
    modules: BTreeSet<String>,
    ids: BTreeMap<String, String>,
    names: BTreeMap<String, Vec<usize>>,
}

impl Links {
    pub(super) fn new(symbols: &[Symbol], modules: &[super::Module]) -> Self {
        let mut links = Self::default();
        for m in modules {
            links.modules.insert(m.name.clone());
            links
                .ids
                .insert(format!("module-{}", anchor(&m.name)), module_url(&m.name));
        }
        for (i, s) in symbols.iter().enumerate() {
            links.ids.insert(s.id.clone(), symbol_url(&s.id));
            links.entries.push(Entry {
                module: s.module.clone(),
                id: s.id.clone(),
                is_impl: s.kind == "impl",
            });
            let mut aliases = BTreeSet::from([s.path.clone(), s.name.clone()]);
            if let Some(parent) = &s.parent {
                aliases.insert(format!("{parent}.{}", s.name));
                aliases.insert(format!("{parent}::{}", s.name));
                aliases.insert(format!("{}::{parent}::{}", s.module, s.name));
            }
            for alias in aliases {
                links.names.entry(alias).or_default().push(i);
            }
        }
        links
    }

    pub(super) fn resolve(&self, owner: &Symbol, target: &str) -> Result<String, String> {
        if target.chars().any(|c| {
            c.is_control() || c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '\\')
        }) {
            return Err(format!("unsafe link: {target}"));
        }
        if let Some((scheme, rest)) = target.split_once("://") {
            if (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
                && !rest.is_empty()
                && !rest.starts_with(['/', '?', '#'])
            {
                return Ok(target.to_owned());
            }
            return Err(format!("unsafe link: {target}"));
        }
        if let Some(url) = self.ids.get(target.strip_prefix('#').unwrap_or(target)) {
            return Ok(url.clone());
        }
        if target.starts_with("//") || target.split("::").any(|part| part.contains(':')) {
            return Err(format!("unsafe link: {target}"));
        }
        let key = target.strip_suffix("()").unwrap_or(target);
        let mut matches: Vec<_> = self
            .names
            .get(key)
            .into_iter()
            .flatten()
            .map(|&i| &self.entries[i])
            .collect();
        if matches.iter().any(|s| s.module == owner.module) {
            matches.retain(|s| s.module == owner.module);
        }
        // Inherent impl blocks share the type's path but keep their own IDs.
        if matches.iter().any(|s| !s.is_impl) {
            matches.retain(|s| !s.is_impl);
        }
        match matches.as_slice() {
            [] if self.modules.contains(target) => Ok(module_url(target)),
            [] => Err(format!("broken link: {target}")),
            [s] => Ok(symbol_url(&s.id)),
            _ => {
                let mut ids: Vec<_> = matches.iter().map(|s| s.id.as_str()).collect();
                ids.sort_unstable();
                Err(format!("ambiguous link {target}: {}", ids.join(", ")))
            }
        }
    }
}
