//! Resolve a tool's location once. Never fall back from a draft to the host filesystem.
use super::*;
use crate::ai::{
    program::Program,
    semantic::{protocol::Sessions, Transaction},
};
use crate::frontend::workspace::LoadedWorkspace;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

pub(super) fn advertise(tools: &mut [Value]) {
    for tool in tools {
        let schema = &mut tool["inputSchema"];
        if schema["properties"].get("source").is_none() {
            continue;
        }
        let props = &mut schema["properties"];
        props["session"] = json!({"type":"string","description":"Active draft instead of source. Defaults to its entry file."});
        props["workspace_root"] = json!({"type":"string","description":"Disk workspace instead of source. Requires file_path."});
        props["file_path"] = json!({"type":"string","description":"Relative .ax path"});
        if let Some(keys) = schema.get_mut("required").and_then(Value::as_array_mut) {
            keys.retain(|key| key != "source");
        }
    }
}

pub(super) enum Location<'a> {
    Disk {
        root: PathBuf,
        path: PathBuf,
        text: String,
    },
    Draft {
        tx: &'a Transaction,
        path: &'a str,
    },
}

impl<'a> Location<'a> {
    pub fn resolve(sessions: &'a Sessions, args: &'a json::Value) -> Result<Option<Self>, String> {
        let text = |key| args.get(key).and_then(json::Value::as_str);
        let (session, root, file) = (text("session"), text("workspace_root"), text("file_path"));
        if (session, root, file) == (None, None, None) {
            return Ok(None);
        }
        if ["source", "file", "root"]
            .iter()
            .any(|key| args.get(key).is_some())
            || session.is_some() == root.is_some()
        {
            return Err("choose one input: source, session, or workspace_root + file_path".into());
        }
        if let Some(name) = session {
            let tx = sessions.transaction(name)?;
            let path = file.unwrap_or_else(|| tx.entry_path());
            if !tx.files().contains_key(path) {
                return Err(format!("unknown session file '{path}'"));
            }
            return Ok(Some(Self::Draft { tx, path }));
        }
        let file = Path::new(file.ok_or("workspace_root requires file_path")?);
        if file.extension().is_none_or(|e| e != "ax")
            || !file.components().all(|c| matches!(c, Component::Normal(_)))
        {
            return Err("file_path must be a relative .ax file within workspace_root".into());
        }
        let root = Path::new(root.ok_or("missing workspace_root")?)
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let path = root.join(file).canonicalize().map_err(|e| e.to_string())?;
        if !path.starts_with(&root) || !path.is_file() || path.extension().is_none_or(|e| e != "ax")
        {
            return Err("file_path must resolve to an .ax file inside workspace_root".into());
        }
        let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        Ok(Some(Self::Disk { root, path, text }))
    }

    pub fn source(&self) -> &str {
        match self {
            Self::Disk { text, .. } => text,
            Self::Draft { tx, path } => &tx.files()[*path],
        }
    }

    pub fn load(&self) -> Result<LoadedWorkspace, LoadError> {
        match self {
            Self::Disk { path, text, .. } => {
                let mut sources = Sources::disk();
                sources.insert(path, text.clone());
                sources.load(path)
            }
            Self::Draft { tx, path } if *path == tx.entry_path() => Ok(tx.linked_workspace()),
            Self::Draft { .. } => Ok(self.program().load(self.source())?.ws),
        }
    }

    pub fn program(&self) -> Program {
        match self {
            Self::Disk { path, .. } => Program::at(path),
            Self::Draft { tx, path } => Program::draft(path, tx.files()),
        }
    }
}
