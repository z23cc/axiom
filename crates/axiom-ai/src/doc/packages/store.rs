use super::validate;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

fn registry(root: &Path) -> Result<(), String> {
    let path = root.as_os_str().to_string_lossy();
    if path.is_empty() || path.contains("://") || path.starts_with("file:") {
        return Err("documentation registry must be a local directory".into());
    }
    Ok(())
}

fn directory(path: &Path, create: bool) -> Result<(), String> {
    if create {
        fs::create_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_symlink() {
        return Err(format!("registry symlink rejected: {}", path.display()));
    }
    if !meta.is_dir() {
        return Err(format!("expected registry directory: {}", path.display()));
    }
    Ok(())
}

fn package_dir(root: &Path, name: &str, create: bool) -> Result<PathBuf, String> {
    registry(root)?;
    validate::name(name)?;
    directory(root, create)?;
    let path = root.join(name);
    directory(&path, create)?;
    Ok(path)
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "expected regular file, no symlink: {}",
            path.display()
        ));
    }
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

pub(super) fn read(root: &Path, name: &str, version: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    validate::version(version)?;
    let path = package_dir(root, name, false)?.join(version);
    directory(&path, false)?;
    Ok((
        read_file(&path.join("package.json"))?,
        read_file(&path.join("index.html"))?,
    ))
}

fn stage_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub(super) fn publish(
    root: &Path,
    name: &str,
    version: &str,
    json: &[u8],
    html: &[u8],
) -> Result<(), String> {
    validate::version(version)?;
    let parent = package_dir(root, name, true)?;
    let dest = parent.join(version);
    let check_existing = || {
        let (old_json, old_html) = read(root, name, version)?;
        if old_json == json && old_html == html {
            Ok(())
        } else {
            Err(format!(
                "{name}@{version} already exists with different content"
            ))
        }
    };
    match fs::symlink_metadata(&dest) {
        Ok(_) => return check_existing(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", dest.display())),
    }

    let stage = tempfile::Builder::new()
        .prefix(".publish-")
        .tempdir_in(&parent)
        .map_err(|e| format!("cannot stage {name}@{version}: {e}"))?;
    stage_file(&stage.path().join("package.json"), json)
        .and_then(|_| stage_file(&stage.path().join("index.html"), html))
        .map_err(|e| format!("cannot write {name}@{version}: {e}"))?;

    // Concurrent publishers only expose complete, nonempty directories.
    match fs::rename(stage.path(), &dest) {
        Ok(()) => {
            let _ = stage.keep();
            Ok(())
        }
        Err(_) if fs::symlink_metadata(&dest).is_ok() => check_existing(),
        Err(e) => Err(format!("cannot publish {name}@{version}: {e}")),
    }
}

pub(super) fn versions(root: &Path, name: &str) -> Result<Vec<String>, String> {
    let parent = package_dir(root, name, false)?;
    let mut found = Vec::new();
    for entry in fs::read_dir(&parent).map_err(|e| format!("{}: {e}", parent.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let version = entry
            .file_name()
            .into_string()
            .map_err(|_| "invalid registry entry")?;
        if version.starts_with('.') {
            continue;
        }
        directory(&entry.path(), false)?;
        found.push((validate::version(&version)?, version));
    }
    found.sort();
    Ok(found.into_iter().map(|(_, version)| version).collect())
}
