//! Fetch immutable snapshots. Only ordinary files enter the package cache.
use super::{Pin, Result};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn checksum(root: &Path, local: bool) -> Result<String> {
    fn visit(path: &Path, local: bool, hash: &mut Sha256) -> Result<()> {
        let kind = path.symlink_metadata()?.file_type();
        if kind.is_file() {
            hash.update(b"file");
            let data = fs::read(path)?;
            hash.update((data.len() as u64).to_le_bytes());
            hash.update(data);
        } else if kind.is_dir() {
            let mut entries = fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
            entries.sort_by_key(|e| e.file_name());
            hash.update(b"{");
            for entry in entries {
                let name = entry.file_name();
                let name = name.to_str().ok_or("non-UTF8 package filename")?;
                if local
                    && (matches!(name, ".git" | ".axiom" | "axiom.lock" | "app" | "app.wasm")
                        || (name == "target" && path.join("Cargo.toml").is_file()))
                {
                    continue;
                }
                hash.update((name.len() as u64).to_le_bytes());
                hash.update(name);
                visit(&entry.path(), local, hash)?;
            }
            hash.update(b"}");
        } else {
            return Err(format!("not a regular package file: {}", path.display()).into());
        }
        Ok(())
    }
    let mut digest = Sha256::new();
    visit(root, local, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

pub(super) fn unique() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        ".tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stage(cache: &Path) -> Result<Stage> {
    for dir in [cache.parent().unwrap(), cache] {
        if !dir.exists() {
            fs::create_dir(dir)?;
        }
        if !dir.symlink_metadata()?.is_dir() {
            return Err(format!("invalid cache directory {}", dir.display()).into());
        }
    }
    let path = cache.join(unique());
    fs::create_dir(&path)?;
    Ok(Stage(path))
}

fn write(root: &Path, file: &str, bytes: &[u8]) -> Result<()> {
    if file.is_empty()
        || file.contains('\\')
        || Path::new(file)
            .components()
            .any(|c| !matches!(c, Component::Normal(name) if name != ".git" && name != ".axiom"))
    {
        return Err(format!("invalid package path: {file}").into());
    }
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap())?;
    use std::io::Write;
    fs::File::create_new(path)?.write_all(bytes)?;
    Ok(())
}

fn output(command: &mut Command) -> Result<Vec<u8>> {
    let out = command.output()?;
    if !out.status.success() {
        return Err(format!("fetch failed: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(out.stdout)
}

#[derive(Deserialize)]
pub(super) struct Registry {
    versions: BTreeMap<String, Release>,
}
#[derive(Deserialize)]
struct Release {
    files: BTreeMap<String, String>,
    checksum: Option<String>,
}

impl Registry {
    pub(super) fn get(base: &str, name: &str) -> Result<Self> {
        let url = format!("{}/{name}.json", base.trim_end_matches('/'));
        let bytes = output(Command::new("curl").args([
            "-q",
            "--fail",
            "--silent",
            "--show-error",
            "--globoff",
            "--proto",
            "=http,https",
            "--max-time",
            "60",
            "--max-filesize",
            "67108864",
            "--",
            &url,
        ]))?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub(super) fn versions(&self) -> Result<Vec<Version>> {
        let mut versions = self
            .versions
            .keys()
            .map(|s| Version::parse(s))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        versions.sort_by(|a, b| b.cmp(a));
        Ok(versions)
    }
}

fn git(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "file:http:https")
        .args(["-c", "core.hooksPath=/dev/null"]);
    cmd
}

fn git_snapshot(url: &str, rev: &str, stage: &Path, root: &Path) -> Result<String> {
    output(git(stage).args([
        "clone",
        "--bare",
        "--no-local",
        "--quiet",
        "--",
        url,
        "repo",
    ]))?;
    let repo = stage.join("repo");
    let commit = String::from_utf8(output(git(&repo).args([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{rev}^{{commit}}"),
    ]))?)?
    .trim()
    .to_owned();
    let tree = output(git(&repo).args(["ls-tree", "-rz", &commit]))?;
    for row in tree.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let (meta, file) = std::str::from_utf8(row)?
            .split_once('\t')
            .ok_or("invalid Git tree")?;
        let mut fields = meta.split(' ');
        if !matches!(fields.next(), Some("100644" | "100755")) || fields.next() != Some("blob") {
            return Err(format!("Git dependency contains non-file '{file}'").into());
        }
        let id = fields.next().ok_or("missing blob")?;
        write(
            root,
            file,
            &output(git(&repo).args(["cat-file", "blob", id]))?,
        )?;
    }
    Ok(commit)
}

fn snapshot_path(cache: &Path, pin: &Pin) -> PathBuf {
    // Pin the cache lookup to the resolved Git commit as well as its file contents.
    let key = match &pin.rev {
        Some(rev) => format!("{:x}", Sha256::digest(format!("{rev}:{}", pin.checksum))),
        None => pin.checksum.clone(),
    };
    cache.join(key)
}

pub(super) fn cached(cache: &Path, pin: &Pin) -> Result<Option<PathBuf>> {
    if pin.checksum.len() != 64 || !pin.checksum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(super::issue("LOCK_INVALID", "invalid axiom.lock checksum"));
    }
    let path = snapshot_path(cache, pin);
    if !path.try_exists()? {
        return Ok(None);
    }
    if cache.canonicalize()? != cache || checksum(&path, false)? != pin.checksum {
        return Err(super::issue(
            "CHECKSUM_MISMATCH",
            format!("checksum mismatch for cached package {}", pin.name),
        ));
    }
    Ok(Some(path))
}

pub(super) fn download(cache: &Path, pin: &mut Pin, index: Option<&Registry>) -> Result<PathBuf> {
    let tmp = stage(cache)?;
    let root = tmp.0.join("tree");
    fs::create_dir(&root)?;
    let expected = if let Some(registry) = index {
        let release = registry
            .versions
            .get(&pin.version)
            .ok_or("missing registry version")?;
        for (file, contents) in &release.files {
            write(&root, file, contents.as_bytes())?;
        }
        release.checksum.as_ref()
    } else {
        let url = pin
            .source
            .strip_prefix("git+")
            .ok_or("unknown package source")?;
        pin.rev = Some(git_snapshot(
            url,
            pin.rev.as_deref().unwrap_or("HEAD"),
            &tmp.0,
            &root,
        )?);
        None
    };
    let sum = checksum(&root, false)?;
    if expected.is_some_and(|s| s != &sum) || (!pin.checksum.is_empty() && pin.checksum != sum) {
        return Err(super::issue(
            "CHECKSUM_MISMATCH",
            format!("checksum mismatch for {}", pin.name),
        ));
    }
    pin.checksum = sum;
    if let Some(path) = cached(cache, pin)? {
        return Ok(path);
    }
    let path = snapshot_path(cache, pin);
    fs::rename(root, &path)?;
    Ok(path)
}
