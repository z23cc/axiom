//! Offline dependency indexes and immutable, directory-backed documentation releases.
mod deprecation;
mod diff;
mod render;
mod source;
mod store;
mod validate;

use super::Index;
use crate::sha256::sha256_hex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

pub const SCHEMA: &str = "axiom.doc.package.v1";

#[derive(Serialize, Deserialize)]
struct Package {
    name: String,
    version: String,
    index: Index,
}

#[derive(Serialize, Deserialize)]
struct Release {
    schema: String,
    package: Package,
    deprecated: Vec<Value>,
    sha256: String,
    html_sha256: String,
}

impl Release {
    fn new(package: Package, html: &[u8]) -> Result<Self, String> {
        validate::release(&package)?;
        let bytes = serde_json::to_vec(&package).map_err(|e| e.to_string())?;
        Ok(Self {
            schema: SCHEMA.into(),
            deprecated: deprecation::list(&package.index),
            sha256: sha256_hex(&bytes),
            html_sha256: sha256_hex(html),
            package,
        })
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec_pretty(self).map_err(|e| e.to_string())
    }

    fn load(root: &Path, name: &str, version: &str) -> Result<Self, String> {
        let (data, html) = store::read(root, name, version)?;
        let stored: Self = serde_json::from_slice(&data)
            .map_err(|e| format!("invalid release {name}@{version}: {e}"))?;
        let release = Self::new(stored.package, &html)?;
        if release.package.name != name
            || release.package.version != version
            || release.bytes()? != data
        {
            return Err(format!(
                "documentation integrity check failed for {name}@{version}"
            ));
        }
        Ok(release)
    }

    fn summary(&self) -> Value {
        json!({"name":self.package.name, "version":self.package.version,
            "sha256":self.sha256, "symbols":self.package.index.symbols.len(),
            "deprecated":self.deprecated})
    }
}

pub fn dependencies(root: &Path) -> Result<Value, String> {
    let packages = source::dependencies(root)?
        .into_iter()
        .map(|package| {
            json!({"name":package.name, "version":package.version, "index":package.index,
            "deprecated":deprecation::list(&package.index)})
        })
        .collect::<Vec<_>>();
    Ok(json!({"packages":packages}))
}

pub fn publish(path: &Path, root: &Path) -> Result<Value, String> {
    let package = source::project(path)?;
    let html = render::html(&package);
    let release = Release::new(package, html.as_bytes())?;
    let package = &release.package;
    store::publish(
        root,
        &package.name,
        &package.version,
        &release.bytes()?,
        html.as_bytes(),
    )?;
    Ok(release.summary())
}

pub fn history(root: &Path, name: &str) -> Result<Value, String> {
    let versions = store::versions(root, name)?
        .into_iter()
        .map(|version| Release::load(root, name, &version).map(|release| release.summary()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"name":name,"versions":versions}))
}

pub fn package(root: &Path, name: &str, version: &str) -> Result<Value, String> {
    serde_json::to_value(Release::load(root, name, version)?).map_err(|e| e.to_string())
}

pub fn compare(root: &Path, name: &str, old: &str, new: &str) -> Result<Value, String> {
    let before = Release::load(root, name, old)?;
    let after = Release::load(root, name, new)?;
    let mut result = diff::compare(&before.package, &after.package);
    result["name"] = json!(name);
    result["old"] = json!(old);
    result["new"] = json!(new);
    Ok(result)
}
