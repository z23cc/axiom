use super::{CommitError, Files, SessionProgram, Snapshot, Workspace};
use crate::frontend::workspace::{parse_import_spec, ImportMap, IndexedFile, Sources};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tempfile::NamedTempFile;

// Only graph-relative data crosses the checkpoint / worker boundary.
// A restored checkpoint never grants write access to a filesystem path.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Graph {
    imports: ImportMap,
    pub(super) read_only: BTreeSet<String>,
}

impl Files {
    pub(crate) fn imports(&self) -> Option<&ImportMap> {
        self.1.as_ref().map(|graph| &graph.imports)
    }

    pub(super) fn link(
        &self,
        entry: &str,
        previous: Option<&SessionProgram>,
        edits: &[IndexedFile],
    ) -> Result<SessionProgram, String> {
        if let Some(graph) = &self.1 {
            let ws = Sources::reload_mapped(
                entry,
                self,
                previous.map(SessionProgram::shared),
                edits,
                Some(&graph.imports),
            )?;
            Ok(SessionProgram::mapped(ws))
        } else if let Some(program) = previous {
            program.relink(entry, self, edits)
        } else {
            SessionProgram::load(entry, self, None)
        }
    }
}

pub(super) struct Disk {
    root: PathBuf,
    baseline: Files,
    metadata: [Option<Vec<u8>>; 2],
}

fn metadata(root: &Path) -> Result<[Option<Vec<u8>>; 2], String> {
    let read = |name| match fs::read(root.join(name)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{name}: {e}")),
    };
    Ok([read("axiom.toml")?, read("axiom.lock")?])
}

fn load(root: &Path) -> Result<(String, Files), String> {
    let (ws, dependencies) = Sources::session(root)?;
    let mut paths = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut graph = Graph {
        imports: BTreeMap::new(),
        read_only: BTreeSet::new(),
    };
    for (name, (path, text, _)) in &ws.files {
        if path.starts_with("<stdlib>") {
            continue;
        }
        let key = if dependencies.contains(path) {
            let key = format!("<dependencies>/{name}.ax");
            graph.read_only.insert(key.clone());
            key
        } else {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "source outside workspace")?;
            if relative.starts_with("<dependencies>") {
                return Err("reserved dependency directory".into());
            }
            relative
                .to_str()
                .ok_or("non-UTF-8 source path")?
                .replace(std::path::MAIN_SEPARATOR, "/")
        };
        paths.insert(name, key.clone());
        sources.insert(key, text.clone());
    }
    let entry = paths[&ws.entry_module].clone();
    if graph.read_only.contains(&entry) {
        return Err("dependency cycle reaches workspace entry".into());
    }
    for (name, (_, _, module)) in &ws.files {
        for spec in &module.imports {
            let (path, _) = parse_import_spec(spec);
            if let Some(target) = ws
                .aliases
                .get(&(name.clone(), path.into()))
                .and_then(|target| paths.get(target))
            {
                graph
                    .imports
                    .entry(name.clone())
                    .or_default()
                    .insert(path.into(), target.clone());
            }
        }
    }
    let mut files = Files::from(sources);
    files.1 = Some(Arc::new(graph));
    Ok((entry, files))
}

impl Workspace {
    pub fn open_workspace(root: &Path) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        if !root.is_dir() {
            return Err("expected a workspace directory".into());
        }
        let metadata = metadata(&root)?;
        let (entry, baseline) = load(&root)?;
        let mut workspace = Self::open(Snapshot::from_files(entry, baseline.clone())?)?;
        workspace.disk = Some(Mutex::new(Disk {
            root,
            baseline,
            metadata,
        }));
        Ok(workspace)
    }

    pub fn flush(
        &self,
        expected_head: Option<u64>,
    ) -> Result<(Snapshot, Vec<String>), CommitError> {
        let disk = self
            .disk
            .as_ref()
            .ok_or_else(|| CommitError::Rejected("open_workspace required".into()))?;
        let mut disk = disk.lock().expect("disk lock poisoned");
        let head = self.head.lock().expect("workspace lock poisoned");
        let snapshot = &head.snapshot;
        if let Some(expected) = expected_head {
            if expected != snapshot.revision() {
                return Err(CommitError::StaleHead {
                    expected,
                    actual: snapshot.revision(),
                });
            }
        }
        let written = disk.write(snapshot).map_err(CommitError::Storage)?;
        Ok((snapshot.clone(), written))
    }
}

fn stage(path: &Path, text: &str) -> std::io::Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(text.as_bytes())?;
    file.as_file()
        .set_permissions(fs::metadata(path)?.permissions())?;
    file.as_file().sync_all()?;
    Ok(file)
}

impl Disk {
    fn check(&self, key: &str) -> Result<PathBuf, String> {
        let path = self.root.join(key);
        if path.canonicalize().as_ref().ok() != Some(&path)
            || fs::read(&path).as_deref().ok() != Some(self.baseline[key].as_bytes())
        {
            return Err(format!("workspace file changed: {key}"));
        }
        Ok(path)
    }

    fn write(&mut self, snapshot: &Snapshot) -> Result<Vec<String>, String> {
        let files = snapshot.files();
        let written: Vec<_> = files
            .iter()
            .filter(|(key, text)| self.baseline.get(*key) != Some(*text))
            .map(|(key, _)| key.clone())
            .collect();
        if written.is_empty() {
            return Ok(written);
        }
        let io = |e: std::io::Error| e.to_string();
        #[cfg(unix)]
        let _lock = {
            let dir = fs::File::open(&self.root).map_err(io)?;
            dir.try_lock().map_err(|e| e.to_string())?;
            dir
        };
        if metadata(&self.root)? != self.metadata
            || load(&self.root)? != (snapshot.entry().to_owned(), self.baseline.clone())
        {
            return Err("workspace changed on disk; reopen before flushing".into());
        }
        let mut staged = Vec::new();
        for key in &written {
            if files.1.as_ref().unwrap().read_only.contains(key) {
                return Err("read-only dependency".into());
            }
            let path = self.check(key)?;
            staged.push((
                key,
                stage(&path, &files[key]).map_err(io)?,
                stage(&path, &self.baseline[key]).map_err(io)?,
            ));
        }
        let mut backups: Vec<(&String, NamedTempFile)> = Vec::new();
        for (key, next, backup) in staged {
            if let Err(error) = self
                .check(key)
                .and_then(|path| next.persist(path).map(|_| ()).map_err(|e| e.to_string()))
            {
                let mut failures = Vec::new();
                for (key, backup) in backups.into_iter().rev() {
                    let path = self.root.join(key);
                    if path.canonicalize().as_ref().ok() != Some(&path)
                        || fs::read(&path).as_deref().ok() != Some(files[key].as_bytes())
                        || backup.persist(path).is_err()
                    {
                        failures.push(key.as_str());
                    }
                }
                if !failures.is_empty() {
                    return Err(format!(
                        "{error}; rollback failed for {}",
                        failures.join(", ")
                    ));
                }
                return Err(error);
            }
            backups.push((key, backup));
        }
        self.baseline = files.clone();
        Ok(written)
    }
}
