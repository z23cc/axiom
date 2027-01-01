//! The one reader of `axiom.toml`, for the loader, `axiom init` and `axiom pkg`.

use crate::lexer::{TokenKind, tokenize};
use serde::Deserialize;
use std::collections::BTreeMap;
use toml::Table;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Manifest {
    #[serde(default)]
    pub package: Package,
    pub workspace: Option<Workspace>,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub dependencies: BTreeMap<String, Dependency>,
    #[serde(flatten)]
    unknown: Table,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workspace {
    pub members: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Package {
    pub version: Option<String>,
    pub name: Option<String>,
    pub entry: Option<toml::Value>,
    #[serde(default)]
    pub multi_version: bool,
    #[serde(flatten)]
    other: Table,
}

/// Without `allow` there is no limit. An empty `allow` permits nothing.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Capabilities {
    pub allow: Option<Vec<String>>,
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(flatten)]
    unknown: Table,
}

/// A string is a local path. Tables select one source and may constrain its version.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Dependency {
    Path(String),
    Table {
        path: Option<String>,
        git: Option<String>,
        rev: Option<String>,
        registry: Option<String>,
        version: Option<String>,
        csg_hash: Option<String>,
        #[serde(flatten)]
        unknown: Table,
    },
}

impl Dependency {
    pub fn path(&self) -> Option<&str> {
        match self {
            Dependency::Path(path) => Some(path),
            Dependency::Table { path, .. } => path.as_deref(),
        }
    }

    pub fn csg_hash(&self) -> Option<&str> {
        match self {
            Dependency::Path(_) => None,
            Dependency::Table { csg_hash, .. } => csg_hash.as_deref(),
        }
    }
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    /// The keys that nothing reads. A limit under a wrong key would limit nothing.
    pub fn unknown_keys(&self) -> Vec<String> {
        const METADATA: [&str; 4] = ["description", "authors", "license", "repository"];
        let top = self.unknown.keys().cloned();
        let package = self.package.other.keys();
        let package = package.filter(|k| !METADATA.contains(&k.as_str()));
        let limits = self.capabilities.unknown.keys();
        let mut keys: Vec<String> = top
            .chain(package.map(|k| format!("package.{k}")))
            .chain(limits.map(|k| format!("capabilities.{k}")))
            .collect();
        for (name, dependency) in &self.dependencies {
            if let Dependency::Table { unknown, .. } = dependency {
                keys.extend(unknown.keys().map(|k| format!("dependencies.{name}.{k}")));
            }
        }
        keys
    }
}

/// Whether `module <name>` is a valid header.
pub fn is_module_name(name: &str) -> bool {
    tokenize(name).is_ok_and(|tokens| {
        matches!(&tokens[..], [word, end] if word.kind == TokenKind::Ident(name.to_owned()) && end.kind == TokenKind::Eof)
    })
}

/// A valid module name for a package in the folder `folder`.
pub fn module_name_for(folder: &str) -> String {
    let word = |c: char| if c.is_ascii_alphanumeric() { c } else { '_' };
    let name: String = folder.chars().map(word).collect();
    if !name.contains(|c: char| c.is_ascii_alphanumeric()) {
        return "axiom_app".into();
    }
    if is_module_name(&name) {
        name
    } else {
        format!("app_{name}")
    }
}
