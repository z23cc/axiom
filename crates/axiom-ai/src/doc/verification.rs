//! Optional, static proof evidence for an index collected from the same workspace.
use super::Index;
use crate::acp::Verification;
use crate::ast::Item;
use crate::frontend::namespaces::base_type;
use crate::workspace::LoadedWorkspace;
use std::collections::BTreeMap;

pub fn annotate(ws: &LoadedWorkspace, index: &mut Index) -> Result<(), String> {
    let report = Verification::check(&ws.merged);
    if let Some(error) = report
        .tier0
        .diagnostics
        .iter()
        .find(|d| d.severity == "ERROR")
    {
        return Err(format!(
            "{} at {}:{}: {}",
            error.code, error.line, error.col, error.message
        ));
    }

    // A repeated verdict name cannot identify a single declaration.
    let mut verdicts = BTreeMap::new();
    for row in report.tier1 {
        verdicts
            .entry(row.fn_name)
            .and_modify(|v| *v = None)
            .or_insert(Some(row.status));
    }

    // merge_files preserves declaration order within each module, entry last.
    // Pair before filtering visibility so imported names use the linker's spelling.
    let others = ws
        .files
        .iter()
        .filter(|(name, _)| **name != ws.entry_module);
    let files = others.chain(ws.files.get_key_value(&ws.entry_module));
    let mut merged = ws.merged.items.iter();
    let mut names = BTreeMap::new();
    for (module, (_, _, source)) in files {
        for item in &source.items {
            match (item, merged.next()) {
                (Item::Fn(f), Some(Item::Fn(linked))) => {
                    names.insert(
                        (module.as_str(), f.name.as_str(), None),
                        linked.name.clone(),
                    );
                }
                (Item::Impl(i), Some(Item::Impl(linked))) if i.type_params.is_empty() => {
                    for method in &i.methods {
                        if !method.type_params.is_empty() {
                            continue;
                        }
                        // Match the SMT method spelling and distinguish trait declarations
                        // from implementations at the same documentation path.
                        let owner = (base_type(&i.target_ty), method.span.line, method.span.col);
                        names.insert(
                            (module.as_str(), method.name.as_str(), Some(owner)),
                            format!("{}.{}", linked.target_ty, method.name),
                        );
                    }
                }
                _ => {}
            }
        }
    }

    for symbol in &mut index.symbols {
        symbol.verification = "not_checked".into();
        let owner = match (symbol.kind.as_str(), symbol.parent.as_deref()) {
            ("fn", None) => None,
            ("method", Some(parent)) => Some((parent, symbol.source.line, symbol.source.column)),
            _ => continue,
        };
        let key = (symbol.module.as_str(), symbol.name.as_str(), owner);
        if let Some(Some(status)) = names.get(&key).and_then(|name| verdicts.get(name)) {
            symbol.verification = status.as_str().to_ascii_lowercase();
        }
    }
    Ok(())
}
