//! One version and source per dependency name across every member.
//! The lock records portable identities, never absolute cache paths.
mod fetch;

use super::manifest::{Dependency, Manifest};
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Debug, Serialize)]
pub struct Resolution {
    pub workspace_root: PathBuf,
    pub lock_present: bool,
    pub members: Vec<PathBuf>,
    pub packages: Vec<ResolvedPackage>,
    #[serde(skip)]
    edges: BTreeMap<(PathBuf, String), PathBuf>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ResolvedPackage {
    pub name: String,
    pub root: PathBuf,
    pub source: String,
    pub version: String,
    pub rev: Option<String>,
    pub checksum: String,
}

impl Resolution {
    pub fn edges(&self) -> impl Iterator<Item = (&Path, &str, &Path)> {
        let roots: BTreeSet<_> = self
            .members
            .iter()
            .chain(self.packages.iter().map(|p| &p.root))
            .collect();
        self.edges.iter().filter_map(move |((from, name), to)| {
            roots
                .contains(from)
                .then_some((from.as_path(), name.as_str(), to.as_path()))
        })
    }

    pub fn for_member(&self, path: &Path) -> Self {
        let selected = vec![path.canonicalize().unwrap_or_else(|_| path.to_owned())];
        let mut reachable: BTreeSet<_> = selected
            .iter()
            .map(|p| {
                if p.is_file() {
                    p.ancestors()
                        .find(|a| a.join("axiom.toml").is_file())
                        .unwrap_or(p)
                        .to_owned()
                } else {
                    p.clone()
                }
            })
            .collect();
        let mut roots_seen = BTreeSet::new();
        while let Some(parent) = reachable.pop_first() {
            for ((dir, _name), child) in &self.edges {
                if dir == &parent && roots_seen.insert(child.clone()) {
                    reachable.insert(child.clone());
                }
            }
        }
        let packages = self
            .packages
            .iter()
            .filter(|p| roots_seen.contains(&p.root))
            .cloned()
            .collect();
        Self {
            workspace_root: self.workspace_root.clone(),
            lock_present: self.lock_present,
            members: selected,
            packages,
            edges: self.edges.clone(),
        }
    }

    pub(crate) fn dependency(&self, dir: &Path, name: &str) -> Option<PathBuf> {
        self.edges
            .get(&(dir.canonicalize().ok()?, name.to_owned()))
            .cloned()
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lock {
    format: u32,
    manifests: BTreeMap<String, String>,
    packages: Vec<Pin>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    name: String,
    version: String,
    source: String,
    rev: Option<String>,
    checksum: String,
}

#[derive(Debug)]
struct MissingPath(String);

impl std::fmt::Display for MissingPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for MissingPath {}

#[derive(Clone)]
struct Request {
    parent: PathBuf,
    name: String,
    source: String,
    path: Option<PathBuf>,
    rev: Option<String>,
    req: Option<VersionReq>,
}

impl Request {
    fn new(parent: &Path, name: &str, dep: &Dependency, remote: bool) -> Result<Self> {
        let (git, rev, registry, version) = match dep {
            Dependency::Path(_) => (None, None, None, None),
            Dependency::Table {
                git,
                rev,
                registry,
                version,
                ..
            } => (
                git.as_deref(),
                rev.clone(),
                registry.as_deref(),
                version.as_deref(),
            ),
        };
        let req = version.map(VersionReq::parse).transpose()?;
        let mut path = None;
        let source = match (dep.path(), git, registry) {
            (Some(local), None, None) if rev.is_none() && !remote => {
                path = Some(parent.join(local).canonicalize().map_err(|e| {
                    MissingPath(format!("dependency '{name}' ({local}): {e}"))
                })?);
                "path".into()
            }
            (None, Some(url), None) if !url.is_empty() => {
                let url = if http(url) {
                    url.to_owned()
                } else if !remote && (!url.contains("://") || url.starts_with("file://")) {
                    let local = url.strip_prefix("file://").unwrap_or(url);
                    // Normalize before comparing sources, without requiring a checkout on replay.
                    let mut absolute = PathBuf::new();
                    for component in parent.join(local).components() {
                        if component == std::path::Component::ParentDir {
                            absolute.pop();
                        } else {
                            absolute.push(component);
                        }
                    }
                    absolute.display().to_string()
                } else {
                    return Err(format!("unsupported Git source for '{name}'").into());
                };
                format!("git+{url}")
            }
            (None, None, Some(url)) if rev.is_none() && req.is_some() && http(url) => {
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)) {
                    return Err(format!("invalid registry package name '{name}'").into());
                }
                format!("registry+{url}")
            }
            _ => return Err(format!(
                "invalid dependency '{name}': choose path, git with optional rev, or HTTP registry with version; fetched packages cannot use local paths"
            ).into()),
        };
        Ok(Self {
            parent: parent.to_owned(),
            name: name.into(),
            source,
            path,
            rev,
            req,
        })
    }

    fn accepts(&self, version: &str) -> bool {
        self.req
            .as_ref()
            .is_none_or(|req| Version::parse(version).is_ok_and(|v| req.matches(&v)))
    }
}

fn http(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

#[derive(Clone)]
struct Choice {
    pin: Pin,
    root: PathBuf,
    requested_rev: Option<String>,
}

#[derive(Clone, Default)]
struct Graph {
    pending: Vec<Request>,
    chosen: BTreeMap<String, Choice>,
    edges: BTreeMap<(PathBuf, String), PathBuf>,
}

impl Graph {
    fn expand(&mut self, root: &Path, manifest: &Manifest, remote: bool) -> Result<()> {
        for (name, dep) in manifest.dependencies.iter().rev() {
            self.pending.push(Request::new(root, name, dep, remote)?);
        }
        Ok(())
    }

    // Path packages are fixed inputs. Discover all their requirements before
    // deciding whether any remote pin can be replayed, even for symbolic Git refs.
    fn prepare_paths(
        &mut self,
        manifests: &mut BTreeMap<String, String>,
        multi_version: bool,
    ) -> Result<()> {
        let mut index = 0;
        let mut visited_roots = BTreeSet::new();
        while let Some(req) = self.pending.get(index) {
            index += 1;
            let Some(root) = req.path.clone() else {
                continue;
            };
            if !multi_version && self.chosen.contains_key(&req.name) {
                continue;
            }
            if multi_version && !visited_roots.insert((req.name.clone(), root.clone())) {
                continue;
            }
            let checksum = fetch::checksum(&root, true)?;
            let label = if multi_version {
                format!("path:{}:{}", req.name, &checksum[..checksum.len().min(12)])
            } else {
                format!("path:{}", req.name)
            };
            let manifest = if root.join("axiom.toml").is_file() {
                if manifests.contains_key(&label) {
                    read(&root)?
                } else {
                    read_input(&root, label, manifests)?
                }
            } else {
                Manifest::default()
            };
            let pin = Pin {
                name: req.name.clone(),
                version: manifest.package.version.clone().unwrap_or_default(),
                source: req.source.clone(),
                rev: None,
                checksum: checksum.clone(),
            };
            let slot_key = if multi_version {
                format!("{}@{}", req.name, &checksum[..checksum.len().min(12)])
            } else {
                req.name.clone()
            };
            self.chosen.entry(slot_key).or_insert(Choice {
                root: root.clone(),
                pin,
                requested_rev: None,
            });
            // Leave each request queued so solve checks every incoming constraint.
            self.expand(&root, &manifest, false)?;
        }
        Ok(())
    }
}

struct Solver<'a> {
    cache: PathBuf,
    locked: Option<&'a Lock>,
    offline: bool,
    multi_version: bool,
    indexes: BTreeMap<(String, String), fetch::Registry>,
}

impl Solver<'_> {
    fn index(&mut self, request: &Request) -> Result<&fetch::Registry> {
        let url = request
            .source
            .strip_prefix("registry+")
            .ok_or("missing registry URL")?;
        let key = (url.to_owned(), request.name.clone());
        if let std::collections::btree_map::Entry::Vacant(slot) = self.indexes.entry(key.clone()) {
            slot.insert(fetch::Registry::get(url, &request.name)?);
        }
        Ok(&self.indexes[&key])
    }

    fn candidates(&mut self, req: &Request) -> Result<Vec<Pin>> {
        if let Some(lock) = self.locked {
            let pin = lock
                .packages
                .iter()
                .find(|p| {
                    p.name == req.name
                        && p.source == req.source
                        && (!self.multi_version || p.version.is_empty() || req.accepts(&p.version))
                })
                .ok_or_else(|| format!("axiom.lock lacks matching source for {}", req.name))?;
            if req.source.starts_with("git+") {
                let rev = pin
                    .rev
                    .as_deref()
                    .ok_or("missing Git commit in axiom.lock")?;
                let commit = |s: &str| {
                    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
                };
                if !commit(rev)
                    || req
                        .rev
                        .as_deref()
                        .is_some_and(|s| commit(s) && !s.eq_ignore_ascii_case(rev))
                {
                    return Err(format!("invalid Git commit in axiom.lock for {}", req.name).into());
                }
            } else if pin.rev.is_some() {
                return Err(format!("unexpected Git commit in axiom.lock for {}", req.name).into());
            }
            return Ok(vec![pin.clone()]);
        }
        let pin = Pin {
            name: req.name.clone(),
            version: String::new(),
            source: req.source.clone(),
            rev: req.rev.clone(),
            checksum: String::new(),
        };
        if req.source.starts_with("registry+") {
            if self.offline {
                return Err(issue(
                    "LOCK_MISSING",
                    "offline registry resolution requires axiom.lock",
                ));
            }
            return Ok(self
                .index(req)?
                .versions()?
                .into_iter()
                .filter(|v| req.accepts(&v.to_string()))
                .map(|v| Pin {
                    version: v.to_string(),
                    ..pin.clone()
                })
                .collect());
        }
        Ok(vec![pin])
    }

    fn choose_remote(&mut self, req: &Request, mut pin: Pin) -> Result<(Choice, Manifest)> {
        let cached = if self.locked.is_some() {
            fetch::cached(&self.cache, &pin)?
        } else {
            None
        };
        let root = if let Some(path) = cached {
            path
        } else {
            if self.offline {
                return Err(issue(
                    if self.locked.is_some() {
                        "OFFLINE_MISS"
                    } else {
                        "LOCK_MISSING"
                    },
                    format!("offline: {} is missing from the package cache", req.name),
                ));
            }
            let cache = self.cache.clone();
            let index = if req.source.starts_with("registry+") {
                Some(self.index(req)?)
            } else {
                None
            };
            fetch::download(&cache, &mut pin, index)?
        };
        let manifest = read(&root)?;
        let version = manifest.package.version.as_deref().unwrap_or("");
        if manifest.package.name.as_deref() != Some(&req.name)
            || (!pin.version.is_empty() && pin.version != version)
        {
            return Err(format!("package identity mismatch for '{}'", req.name).into());
        }
        Version::parse(version)?;
        if let Some(entry) = &manifest.package.entry {
            let file = root
                .join(entry.as_str().ok_or("invalid package entry")?)
                .canonicalize()?;
            if !file.starts_with(&root) {
                return Err(format!("entry escapes package {}", req.name).into());
            }
        }
        if !req.accepts(version) {
            return Err(issue(
                "DEPENDENCY_CONFLICT",
                format!(
                    "version conflict: {} {version} does not match {:?}",
                    req.name, req.req
                ),
            ));
        }
        pin.version = version.to_owned();
        Ok((
            Choice {
                root,
                pin,
                requested_rev: req.rev.clone(),
            },
            manifest,
        ))
    }

    fn solve(&mut self, mut graph: Graph) -> Result<Graph> {
        // Retain the decision point until all later constraints (including siblings)
        // have matched. A conflicting diamond can require an older parent release.
        while let Some(req) = graph.pending.pop() {
            let key = (req.parent.clone(), req.name.clone());
            if self.multi_version {
                if let Some(found) = graph.chosen.values().find(|c| {
                    c.pin.name == req.name
                        && c.pin.source == req.source
                        && c.requested_rev == req.rev
                        && req.path.as_ref().is_none_or(|p| *p == c.root)
                        && (c.pin.version.is_empty() || req.accepts(&c.pin.version))
                }) {
                    graph.edges.insert(key, found.root.clone());
                    continue;
                }
            } else if let Some(found) = graph.chosen.get(&req.name) {
                if found.pin.source != req.source
                    || found.requested_rev != req.rev
                    || req.path.as_ref().is_some_and(|p| *p != found.root)
                    || !req.accepts(&found.pin.version)
                {
                    return Err(issue(
                        "DEPENDENCY_CONFLICT",
                        format!(
                            "dependency conflict for '{}' at {}: selected {} {}",
                            req.name,
                            req.parent.display(),
                            found.pin.source,
                            found.pin.version
                        ),
                    ));
                }
                graph.edges.insert(key, found.root.clone());
                continue;
            }
            let candidates = self.candidates(&req)?;
            let mut last = None;
            for pin in candidates {
                let result = (|| {
                    let (choice, manifest) = self.choose_remote(&req, pin)?;
                    let mut next = graph.clone();
                    next.edges.insert(key.clone(), choice.root.clone());
                    next.expand(&choice.root, &manifest, true)?;
                    let slot_key = if self.multi_version {
                        format!(
                            "{}@{}#{}",
                            req.name,
                            choice.pin.version,
                            &choice.pin.checksum[..choice.pin.checksum.len().min(12)]
                        )
                    } else {
                        req.name.clone()
                    };
                    next.chosen.insert(slot_key, choice);
                    self.solve(next)
                })();
                match result {
                    Ok(done) => return Ok(done),
                    Err(e) => last = Some(e),
                }
            }
            return Err(last.unwrap_or_else(|| {
                issue(
                    "DEPENDENCY_CONFLICT",
                    format!("version conflict: no matching release for {}", req.name),
                )
            }));
        }
        Ok(graph)
    }
}

fn read(root: &Path) -> Result<Manifest> {
    let path = root.join("axiom.toml");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Manifest::parse(&text).map_err(|e| format!("{}: {e}", path.display()).into())
}

fn read_input(
    root: &Path,
    label: String,
    manifests: &mut BTreeMap<String, String>,
) -> Result<Manifest> {
    let path = root.join("axiom.toml");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let digest = format!("{:x}", Sha256::digest(text.as_bytes()));
    if manifests.insert(label.clone(), digest).is_some() {
        return Err(format!("duplicate manifest identity {label}").into());
    }
    Manifest::parse(&text).map_err(|e| format!("{}: {e}", path.display()).into())
}

fn project(path: &Path) -> Result<(PathBuf, Vec<PathBuf>)> {
    let directory = if path.is_file() {
        path.ancestors()
            .skip(1)
            .take(4)
            .find(|p| p.join("axiom.toml").is_file())
            .unwrap_or(path)
    } else {
        path
    };
    for root in directory.ancestors() {
        if !root.join("axiom.toml").is_file() {
            continue;
        }
        let manifest = match read(root) {
            Ok(m) => m,
            Err(_) if root != directory => continue,
            Err(e) => return Err(e),
        };
        let Some(workspace) = manifest.workspace else {
            continue;
        };
        if root != directory
            && !workspace
                .members
                .iter()
                .any(|m| root.join(m).canonicalize().as_deref().ok() == Some(directory))
        {
            continue;
        }
        let mut members = BTreeSet::new();
        for member in workspace.members {
            let path = root
                .join(&member)
                .canonicalize()
                .map_err(|e| format!("workspace member {member}: {e}"))?;
            if !path.starts_with(root)
                || !path.join("axiom.toml").is_file()
                || !members.insert(path)
            {
                return Err(format!("invalid or duplicate workspace member {member}").into());
            }
        }
        if members.is_empty() {
            return Err("workspace has no members".into());
        }
        return Ok((root.to_owned(), members.into_iter().collect()));
    }
    Ok((directory.to_owned(), vec![directory.to_owned()]))
}

pub fn resolve(path: &Path, args: &[String]) -> std::result::Result<Resolution, String> {
    resolve_inner(path, args, Mode::Automatic).map_err(|e| e.to_string())
}

pub fn for_audit(path: &Path, args: &[String]) -> std::result::Result<Option<Resolution>, String> {
    for_pkg(path, args, Mode::Audit).map_err(|e| e.message)
}

#[derive(Debug)]
pub struct Failure {
    pub code: &'static str,
    pub message: String,
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Failure {}

fn issue(code: &'static str, message: impl Into<String>) -> Box<dyn std::error::Error> {
    Box::new(Failure {
        code,
        message: message.into(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Automatic,
    Audit,
    Inspect,
    Resolve,
}

pub fn for_pkg(
    path: &Path,
    args: &[String],
    mode: Mode,
) -> std::result::Result<Option<Resolution>, Failure> {
    match resolve_inner(path, args, mode) {
        Ok(r) => Ok(Some(r)),
        // Let the audit attach MISSING_DEPENDENCY to the declaring package.
        Err(e)
            if mode == Mode::Audit
                && e.is::<MissingPath>()
                && !args
                    .iter()
                    .any(|s| matches!(s.as_str(), "--locked" | "--offline")) =>
        {
            Ok(None)
        }
        Err(e) => Err(*e.downcast::<Failure>().unwrap_or_else(|e| {
            Box::new(Failure {
                code: if e.is::<MissingPath>() {
                    "MISSING_DEPENDENCY"
                } else {
                    "RESOLUTION_FAILED"
                },
                message: e.to_string(),
            })
        })),
    }
}

pub(crate) fn replay(path: &Path) -> std::result::Result<Option<Resolution>, String> {
    if !path.ancestors().any(|p| p.join("axiom.lock").is_file()) {
        return Ok(None);
    }
    let (root, _) = project(path).map_err(|e| e.to_string())?;
    if !root.join("axiom.lock").is_file() {
        return Ok(None);
    }
    resolve(path, &["--offline".into(), "--locked".into()]).map(Some)
}

fn resolve_inner(path: &Path, args: &[String], mode: Mode) -> Result<Resolution> {
    let requested = path.canonicalize()?;
    let (root, members) = project(&requested)?;
    let flag = |arg: &str| args.iter().any(|s| s == arg);
    let locked = flag("--locked");
    let inspect = mode == Mode::Inspect;
    let offline = inspect || flag("--offline");
    let explicit = mode == Mode::Resolve;
    if !root.join("axiom.toml").is_file() {
        if explicit || locked || inspect {
            return Err(issue("MANIFEST_MISSING", "missing axiom.toml"));
        }
        return Ok(Resolution {
            workspace_root: root,
            lock_present: false,
            members: vec![requested],
            packages: vec![],
            edges: BTreeMap::new(),
        });
    }
    let mut graph = Graph::default();
    let mut manifests = BTreeMap::new();
    let mut multi_version = false;
    for dir in std::iter::once(&root).chain(members.iter().filter(|m| **m != root)) {
        let label = dir.strip_prefix(&root)?.join("axiom.toml");
        let manifest = read_input(dir, label.display().to_string(), &mut manifests)?;
        multi_version |= manifest.package.multi_version;
        if members.contains(dir) {
            graph.expand(dir, &manifest, false)?;
        }
    }
    graph.prepare_paths(&mut manifests, multi_version)?;
    let lockpath = root.join("axiom.lock");
    let old: Option<Lock> = if lockpath.try_exists()? {
        let data = fs::read(&lockpath)?;
        Some(
            serde_json::from_slice(&data)
                .map_err(|e| issue("LOCK_INVALID", format!("invalid axiom.lock: {e}")))?,
        )
    } else {
        None
    };
    let replay = old
        .as_ref()
        .filter(|l| l.format == 1 && l.manifests == manifests);
    if replay.is_none() && (locked || (offline && old.is_some())) {
        return Err(issue(
            if old.is_some() {
                "LOCK_STALE"
            } else {
                "LOCK_MISSING"
            },
            "missing or stale axiom.lock (--locked or --offline)",
        ));
    }
    let mut solver = Solver {
        cache: root.join(".axiom/packages"),
        locked: replay,
        offline,
        multi_version,
        indexes: BTreeMap::new(),
    };
    let graph = solver.solve(graph)?;
    let lock = Lock {
        format: 1,
        manifests,
        packages: graph.chosen.values().map(|c| c.pin.clone()).collect(),
    };
    let mut lock_present = old.is_some();
    if old.as_ref() != Some(&lock) {
        if locked || (offline && old.is_some()) {
            return Err(issue(
                "CHECKSUM_MISMATCH",
                "axiom.lock checksum or dependency graph mismatch",
            ));
        }
        if !inspect
            && (explicit
                || old.is_some()
                || members.len() > 1
                || root != members[0]
                || graph.chosen.values().any(|c| c.pin.source != "path"))
        {
            let tmp = root.join(fetch::unique());
            let mut bytes = serde_json::to_vec_pretty(&lock)?;
            bytes.push(b'\n');
            use std::io::Write;
            fs::File::create_new(&tmp)?.write_all(&bytes)?;
            fs::rename(tmp, lockpath)?;
            lock_present = true;
        }
    }
    let selected = if requested == root {
        members
    } else {
        vec![requested.clone()]
    };
    let packages = graph
        .chosen
        .into_values()
        .map(|c| ResolvedPackage {
            name: c.pin.name,
            root: c.root,
            source: c.pin.source,
            version: c.pin.version,
            rev: c.pin.rev,
            checksum: c.pin.checksum,
        })
        .collect();
    let all = Resolution {
        workspace_root: root,
        lock_present,
        members: selected,
        packages,
        edges: graph.edges,
    };
    Ok(if requested == all.workspace_root {
        all
    } else {
        all.for_member(&requested)
    })
}
