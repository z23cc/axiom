use super::Package;
use crate::doc::{SCHEMA, Symbol};
use semver::Version;

pub(super) fn name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err(format!("invalid package name {name:?}"));
    }
    Ok(())
}

pub(super) fn version(version: &str) -> Result<Version, String> {
    Version::parse(version).map_err(|e| format!("invalid package version {version:?}: {e}"))
}

pub(super) fn release(package: &Package) -> Result<(), String> {
    name(&package.name)?;
    version(&package.version)?;
    let index = &package.index;
    if index.schema != SCHEMA {
        return Err(format!(
            "unsupported documentation schema {:?}",
            index.schema
        ));
    }
    if index.compiler_version.trim().is_empty() {
        return Err("missing compiler version".into());
    }
    let symbols = &index.symbols;
    if symbols.is_empty() {
        return Err("package has no public API".into());
    }
    if !symbols.is_sorted_by(|a, b| a.id < b.id) {
        return Err("documentation IDs must be sorted and unique".into());
    }
    for symbol in symbols {
        validate_symbol(symbol).map_err(|e| format!("{}: {e}", symbol.id))?;
        if !symbol.related.is_sorted_by(|a, b| a < b) {
            return Err(format!(
                "{}: related IDs must be sorted and unique",
                symbol.id
            ));
        }
        for id in &symbol.related {
            if id == &symbol.id || symbols.binary_search_by(|s| s.id.cmp(id)).is_err() {
                return Err(format!("{}: invalid related ID {id:?}", symbol.id));
            }
        }
    }
    Ok(())
}

fn validate_symbol(symbol: &Symbol) -> Result<(), &'static str> {
    if symbol.visibility != "public" {
        return Err("expected public visibility");
    }
    if !matches!(
        symbol.kind.as_str(),
        "fn" | "extern"
            | "struct"
            | "table"
            | "enum"
            | "effect"
            | "type"
            | "trait"
            | "impl"
            | "method"
    ) {
        return Err("unknown symbol kind");
    }
    if symbol.id.is_empty()
        || !symbol
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-~".contains(&b))
        || symbol.module.trim().is_empty()
        || symbol.name.trim().is_empty()
        || symbol.signature.trim().is_empty()
    {
        return Err("invalid symbol ID, module, name or signature");
    }
    let path = match (symbol.kind.as_str(), symbol.parent.as_deref()) {
        ("method", Some(owner)) if !owner.trim().is_empty() => {
            format!("{}::{owner}.{}", symbol.module, symbol.name)
        }
        ("method", _) | (_, Some(_)) => return Err("invalid symbol parent"),
        (_, None) => format!("{}::{}", symbol.module, symbol.name),
    };
    if symbol.path != path {
        return Err("inconsistent symbol path");
    }
    let source = &symbol.source;
    // A package may be read on a different platform from the publisher.
    if source.file.contains([':', '\0'])
        || source
            .file
            .split(['/', '\\'])
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return Err("expected a relative source path without traversal");
    }
    if source.line == 0 || source.column == 0 {
        return Err("invalid source position");
    }
    if symbol
        .examples
        .iter()
        .any(|e| e.line == 0 || e.language != "axiom")
    {
        return Err("invalid documentation example");
    }
    if symbol
        .metadata
        .parameters
        .iter()
        .any(|p| !matches!(p.mode.as_str(), "mut" | "take" | "borrowed" | "value"))
        || symbol.metadata.fields.iter().any(|p| p.mode != "value")
    {
        return Err("invalid parameter or field mode");
    }
    Ok(())
}
