use super::*;
use crate::ast::Item;
use crate::parser::{parse_module, parse_with_ranges};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Replacement {
    Body { fn_name: String, code: String },
    Declaration(Declaration),
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Declaration {
    AddStruct {
        name: String,
        code: String,
    },
    AddEnum {
        name: String,
        code: String,
    },
    ReplaceStruct {
        name: String,
        code: String,
    },
    ReplaceEnum {
        name: String,
        code: String,
    },
    AddFn {
        fn_name: String,
        code: String,
    },
    RemoveFn {
        fn_name: String,
    },
    AddTest {
        test_name: String,
        path: Option<String>,
        code: String,
    },
    RemoveTest {
        test_name: String,
        path: Option<String>,
    },
}

impl Transaction {
    pub(super) fn edit_items(&mut self, edits: Vec<Replacement>) -> Result<(), String> {
        self.stage_items(edits, None)
    }

    fn stage_items(
        &mut self,
        edits: Vec<Replacement>,
        retired: Option<&str>,
    ) -> Result<(), String> {
        if self.adds_function() {
            return Err("AddFn must be the only edit in a transaction".into());
        }
        if self.declarations.is_empty()
            && edits.iter().all(|e| matches!(e, Replacement::Body { .. }))
        {
            return self.patch(PatchOp::Batch(
                edits
                    .into_iter()
                    .map(|e| {
                        let Replacement::Body { fn_name, code } = e else {
                            unreachable!()
                        };
                        PatchOp::ReplaceBody {
                            fn_name,
                            body_src: code,
                        }
                    })
                    .collect(),
            ));
        }
        if edits.is_empty() {
            return Err("empty batch".into());
        }
        let entry = self.base.snapshot.entry();
        let mut files = self.files().clone();
        let mut writes = BTreeSet::new();
        let mut declarations = self.declarations.clone();
        let mut appends = Vec::new();
        let mut additions = Vec::new();
        let mut callers = BTreeMap::<&str, BTreeMap<&str, String>>::new();
        for edit in edits {
            use Declaration::*;
            let mut type_edit = None;
            let (name, test_path, add, body) = match edit {
                Replacement::Body { fn_name, code } => (fn_name, None, None, Some(code)),
                Replacement::Declaration(d) => match d {
                    AddStruct { name, code } => {
                        type_edit = Some((false, false));
                        (name, None, Some(code), None)
                    }
                    AddEnum { name, code } => {
                        type_edit = Some((true, false));
                        (name, None, Some(code), None)
                    }
                    ReplaceStruct { name, code } => {
                        type_edit = Some((false, true));
                        (name, None, Some(code), None)
                    }
                    ReplaceEnum { name, code } => {
                        type_edit = Some((true, true));
                        (name, None, Some(code), None)
                    }
                    AddFn { fn_name, code } => (fn_name, None, Some(code), None),
                    RemoveFn { fn_name } => (fn_name, None, None, None),
                    AddTest {
                        test_name,
                        path,
                        code,
                    } => (
                        test_name,
                        Some(path.unwrap_or_else(|| entry.into())),
                        Some(code),
                        None,
                    ),
                    RemoveTest { test_name, path } => (
                        test_name,
                        Some(path.unwrap_or_else(|| entry.into())),
                        None,
                        None,
                    ),
                },
            };
            // Migration callers are existing functions, all following the
            // remove/add pair. Resolve them against the same immutable index.
            if retired.is_some() {
                if let Some(code) = body {
                    let (key, path) = self.require_function(&name)?;
                    if !writes.insert(key.to_owned()) {
                        return Err(format!("duplicate batch target '{key}'"));
                    }
                    let local = key.rsplit("::").next().unwrap();
                    callers.entry(path).or_default().insert(local, code);
                    continue;
                }
            }
            let test = test_path.is_some();
            let (path, local) = if let Some(path) = test_path {
                (path, name.as_str())
            } else if let Some((owner, local)) = name.rsplit_once("::") {
                let path = files
                    .iter()
                    .find(|(_, text)| parse_module(text).is_ok_and(|m| m.name == owner))
                    .ok_or_else(|| format!("unknown module '{owner}'"))?
                    .0
                    .clone();
                (path, local)
            } else {
                (entry.to_owned(), name.as_str())
            };
            let text = files.editable(&path)?;
            if let Some((enumeration, replace)) = type_edit {
                let recipe = append::Append::stage_type(
                    path.clone(),
                    local.into(),
                    add.unwrap(),
                    enumeration,
                    replace,
                    text,
                )?;
                if declarations.insert(recipe.key.clone(), path).is_some() {
                    return Err("duplicate type edit".into());
                }
                writes.insert(recipe.key.clone());
                additions.push(recipe);
                continue;
            }
            let key = if test {
                format!("test:{}:{path}:{local}", path.len())
            } else if path == entry {
                local.to_string()
            } else {
                name.clone()
            };
            if !writes.insert(key.clone()) {
                return Err(format!("duplicate batch target '{key}'"));
            }
            if let Some(body_src) = body {
                *text = apply_patch_op(
                    text,
                    &PatchOp::ReplaceBody {
                        fn_name: local.into(),
                        body_src,
                    },
                )?
                .0
                .into();
                continue;
            }
            if declarations.insert(key.clone(), path.clone()).is_some() {
                return Err(format!("duplicate declaration edit '{key}'"));
            }
            let (module, ranges) = parse_with_ranges(text).map_err(|e| e.message)?;
            let mut found = module.items.iter().zip(ranges).filter(|(it, _)| match it {
                Item::Fn(f) => !test && f.name == local,
                Item::Test(t) => test && t.name == local,
                _ => false,
            });
            if let Some(code) = add {
                if found.next().is_some() {
                    return Err(format!("duplicate declaration '{key}'"));
                }
                let op = if test {
                    PatchOp::AddTest { test_src: code }
                } else {
                    PatchOp::AddFn { fn_src: code }
                };
                let (updated, actual, _) = apply_patch_op(text, &op)?;
                if actual != local {
                    return Err("declaration name mismatch".into());
                }
                if test {
                    appends.push(Edit { path, op });
                } else if let PatchOp::AddFn { fn_src } = op {
                    additions.push(append::Append {
                        key,
                        path,
                        name: local.into(),
                        code: fn_src,
                        members: vec![],
                        original: None,
                    });
                }
                *text = Arc::new(updated);
            } else {
                let (_, range) = found
                    .next()
                    .ok_or_else(|| format!("unknown declaration '{key}'"))?;
                if found.next().is_some() {
                    return Err("ambiguous declaration".into());
                }
                Arc::make_mut(text).replace_range(range, "");
            }
        }
        for (path, bodies) in callers {
            let text = files.editable(path)?;
            *text = crate::patch::replace_bodies(text, bodies)?.into();
        }
        if let Some(name) = retired {
            if mentions(&files, name) {
                return Err(format!(
                    "retired identifier '{name}' remains in the workspace"
                ));
            }
        }
        let before = &self.analysis().program;
        let after = files.link(entry, Some(before), &[])?;
        let mut cache = IncrementalDb::new();
        let cache_hits = validate_graph(before, &after, &mut cache, false, true)?;
        self.draft = Some(Draft::new(
            files,
            Analysis::shared(after, cache),
            cache_hits,
        ));
        // Editing a newly added body invalidates its original append recipe
        // even though the set of distinct write keys has not changed.
        self.appends.retain(|recipe| !writes.contains(&recipe.key));
        self.appends.extend(additions);
        self.test_appends.extend(appends);
        self.declarations = declarations;
        self.writes.extend(writes);
        self.fills.clear();
        Ok(())
    }
}

// A valid program can silently fall back to an import or a constructor after
// removal. Check both spellings, including expressions inside format strings.
fn mentions(files: &Files, name: &str) -> bool {
    files.values().any(|source| {
        crate::ai::evidence::code_tokens(source).iter().any(
            |token| matches!(&token.kind, crate::lexer::TokenKind::Ident(word) if word == name),
        )
    })
}

impl Transaction {
    pub(super) fn migrate_fn(
        &mut self,
        name: &str,
        symbol_id: &str,
        code: String,
        callers: Vec<Replacement>,
    ) -> Result<(), String> {
        if self.draft.is_some() {
            return Err("migration requires an unedited draft".into());
        }
        let base = &self.base.snapshot;
        let (key, path) = self.require_function(name)?;
        if base.symbol_id(key).as_deref() != Some(symbol_id) {
            return Err("migration target identity mismatch".into());
        }
        let local = key.rsplit_once("::").map_or(key, |(_, name)| name);
        let owner = parse_module(&base.files()[path]).map_err(|e| e.message)?;
        let original = owner
            .items
            .iter()
            .find_map(|item| match item {
                Item::Fn(f) if f.name == local => Some(f),
                _ => None,
            })
            .ok_or("missing migration target")?;
        let replacement =
            parse_module(&format!("module {}\n{code}\n", owner.name)).map_err(|e| e.message)?;
        let [Item::Fn(next)] = replacement.items.as_slice() else {
            return Err("expected a single replacement function".into());
        };
        if next.name == local || mentions(base.files(), &next.name) {
            return Err(format!(
                "expected a fresh function name, found '{}'",
                next.name
            ));
        }
        if owner.public_symbols.contains(local) != replacement.public_symbols.contains(&next.name)
            || original.is_priv != next.is_priv
            || original.uses != next.uses
            || original.fails != next.fails
            || original.tier != next.tier
        {
            return Err(
                "migration must preserve visibility, tier, capabilities and failures".into(),
            );
        }
        if !original.requires.is_empty()
            || !original.ensures.is_empty()
            || original.decreases.is_some()
        {
            let mut renamed = original.clone();
            renamed.name.clone_from(&next.name);
            renamed.body = next.body.clone();
            if !crate::fmt::same_meaning(&renamed, next) {
                return Err(
                    "migration cannot change an existing explicit contract or its signature".into(),
                );
            }
        }
        let new_key = if path == base.entry() {
            next.name.clone()
        } else {
            format!("{}::{}", owner.name, next.name)
        };
        let mut edits = vec![
            Replacement::Declaration(Declaration::RemoveFn {
                fn_name: key.to_owned(),
            }),
            Replacement::Declaration(Declaration::AddFn {
                fn_name: new_key,
                code,
            }),
        ];
        edits.extend(callers);
        let retired = local.to_owned();
        self.stage_items(edits, Some(&retired))
    }
}
