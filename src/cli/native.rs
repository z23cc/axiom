//! Native adapters are executable code. Resolve and authorize the entire graph
//! before starting any compiler, Cargo build script, or pkg-config invocation.
use crate::frontend::resolve::{Resolution, ResolvedPackage};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Recipe {
    sources: Vec<PathBuf>,
    pkg_config: Vec<String>,
    libraries: Vec<String>,
    cflags: Vec<String>,
    cargo_staticlib: Option<String>,
}

struct Adapter {
    package: ResolvedPackage,
    recipe: Recipe,
    bundled: bool,
    offline: bool,
}

#[derive(Default)]
pub(super) struct Plan(Vec<Adapter>);

fn bundled(package: &ResolvedPackage) -> bool {
    // Never grant implicit trust based on a dependency name or caller's cwd.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("packages");
    package.source == "path"
        && matches!(
            package.name.as_str(),
            "crypto"
                | "https"
                | "osio"
                | "postgres"
                | "proc"
                | "reactor_tls"
                | "redis"
                | "sqlite"
                | "temporal"
                | "textobs"
        )
        && package.root == root.join(&package.name)
}

pub(super) struct Discovery {
    pub package: ResolvedPackage,
    pub path: PathBuf,
    pub bundled: bool,
}

pub(super) fn discover(graph: &Resolution) -> Result<Vec<Discovery>, String> {
    let mut recipes = Vec::new();
    for package in &graph.packages {
        if !package.root.is_dir() {
            continue;
        }
        let path = package.root.join("native.json");
        if !path
            .try_exists()
            .map_err(|e| format!("{}: {e}", path.display()))?
        {
            continue;
        }
        let bundled = bundled(package);

        recipes.push(Discovery {
            package: package.clone(),
            path,
            bundled,
        });
    }
    Ok(recipes)
}

pub(super) struct PlanError {
    pub code: &'static str,
    pub message: String,
}
impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl From<String> for PlanError {
    fn from(message: String) -> Self {
        Self {
            code: "NATIVE_RECIPE_INVALID",
            message,
        }
    }
}

impl Plan {
    pub(super) fn load(graph: Resolution, args: &[String]) -> Result<Self, PlanError> {
        let mut adapters = Vec::new();
        if args.iter().any(|a| a == "--no-native") {
            return Ok(Self(adapters));
        }

        for Discovery {
            package,
            path,
            bundled,
        } in discover(&graph)?
        {
            if !bundled
                && !args
                    .windows(2)
                    .any(|p| p[0] == "--trust-native" && p[1] == package.name)
            {
                return Err(PlanError {
                    code: "NATIVE_TRUST_REQUIRED",
                    message: format!(
                        "native code in '{}' ({}, {}) requires explicit trust: --trust-native {}",
                        package.name,
                        package.source,
                        package.root.display(),
                        package.name
                    ),
                });
            }
            let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let recipe: Recipe =
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            if recipe.sources.is_empty() && recipe.cargo_staticlib.is_none() {
                return Err(
                    format!("{}: expected sources or cargo_staticlib", path.display()).into(),
                );
            }
            adapters.push(Adapter {
                package,
                recipe,
                bundled,
                offline: args.iter().any(|a| a == "--offline"),
            });
        }
        Ok(Self(adapters))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn compile(
        &self,
        debug: bool,
        inputs: &mut Vec<OsString>,
    ) -> Result<Option<tempfile::TempDir>, String> {
        if self.is_empty() {
            return Ok(None);
        }
        let temp = tempfile::Builder::new()
            .prefix("axiom-native-")
            .tempdir()
            .map_err(|e| format!("native build directory: {e}"))?;
        let mut libs = Vec::new();
        let config = if self.0.iter().any(|a| !a.recipe.pkg_config.is_empty()) {
            pkg_config_path()?
        } else {
            None
        };
        for (index, adapter) in self.0.iter().enumerate() {
            let dir = temp.path().join(index.to_string());
            fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            adapter
                .compile(&dir, config.as_ref(), inputs, &mut libs, debug)
                .map_err(|e| format!("native adapter '{}': {e}", adapter.package.name))?;
        }
        inputs.extend(libs);
        Ok(Some(temp))
    }
}

impl Adapter {
    fn compile(
        &self,
        dir: &Path,
        config: Option<&OsString>,
        inputs: &mut Vec<OsString>,
        libs: &mut Vec<OsString>,
        debug: bool,
    ) -> Result<(), String> {
        let root = &self.package.root;
        let recipe = &self.recipe;
        let flags = |option: &str| -> Result<Vec<String>, String> {
            if recipe.pkg_config.is_empty() {
                return Ok(Vec::new());
            }
            let mut cmd = Command::new("pkg-config");
            if let Some(paths) = config {
                cmd.env("PKG_CONFIG_PATH", paths);
            }
            cmd.arg(option).args(&recipe.pkg_config);
            let stdout = run(&mut cmd)?;
            shlex::split(&stdout).ok_or_else(|| format!("invalid pkg-config output: {stdout}"))
        };
        let mut cflags = flags("--cflags")?;
        if debug {
            cflags.extend(
                [
                    "-gdwarf-5",
                    "-fno-omit-frame-pointer",
                    "-fno-optimize-sibling-calls",
                ]
                .map(String::from),
            );
        }
        let cc = env::var_os("CC").unwrap_or_else(|| "cc".into());
        let mut sources = Vec::new();
        for src in &recipe.sources {
            let source = root
                .join(src)
                .canonicalize()
                .map_err(|e| format!("{}: {e}", src.display()))?;
            if !source.starts_with(root) || source.extension().is_none_or(|s| s != "c") {
                return Err(format!(
                    "expected C source inside package: {}",
                    src.display()
                ));
            }
            sources.push(source);
        }
        if !sources.is_empty() {
            // GNU ar on PATH may misalign Mach-O members for Apple's linker.
            let default_ar = if cfg!(target_os = "macos") {
                "/usr/bin/ar"
            } else {
                "ar"
            };
            let ar = env::var_os("AR").unwrap_or_else(|| default_ar.into());
            let key = self.cache_key(&[&cc, &ar], &cflags, false);
            let archive = cached("c", key, |dependencies| {
                let mut objects = Vec::new();
                for (index, source) in sources.iter().enumerate() {
                    let obj = dir.join(format!("{index}.o"));
                    let deps = dir.join(format!("{index}.d"));
                    run(Command::new(&cc)
                        .current_dir(root)
                        .arg("-O2")
                        .args(&recipe.cflags)
                        .args(&cflags)
                        .args(["-MD", "-MT", "axiom", "-MF"])
                        .arg(&deps)
                        .arg("-c")
                        .arg(source)
                        .arg("-o")
                        .arg(&obj))?;
                    if let Some(paths) = dependencies {
                        match header_paths(root, &deps) {
                            Some(files) => paths.extend(files),
                            None => *dependencies = None,
                        }
                    }
                    objects.push(obj);
                }
                let archive = dir.join("adapter.a");
                run(Command::new(&ar).arg("rcs").arg(&archive).args(objects))?;
                Ok(archive)
            })?;
            inputs.push(archive.into());
        }
        if let Some(name) = &recipe.cargo_staticlib {
            if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return Err(format!("invalid cargo_staticlib: {name}"));
            }
            let key = self.cache_key(&["cargo".as_ref(), "rustc".as_ref(), &cc], &[], true);
            let archive = cached("rust", key, |_| {
                // A private target avoids publishing stale Cargo outputs or racing another build.
                let target = dir.join("target");
                let mut cargo = Command::new("cargo");
                cargo
                    .current_dir(root)
                    .args([
                        "build",
                        "--locked",
                        "--release",
                        "--lib",
                        "--manifest-path",
                        "Cargo.toml",
                        "--target-dir",
                    ])
                    .arg(&target);
                if self.offline {
                    cargo.arg("--offline");
                }
                run(&mut cargo)?;
                let archive = target.join("release").join(format!("lib{name}.a"));
                if !archive.is_file() {
                    return Err(format!("missing static library {}", archive.display()));
                }
                Ok(archive)
            })?;
            inputs.push(archive.into());
        }
        libs.extend(flags("--libs")?.into_iter().map(OsString::from));
        libs.extend(
            recipe
                .libraries
                .iter()
                .map(|name| OsString::from(format!("-l{name}"))),
        );
        Ok(())
    }
    fn cache_key(&self, tools: &[&std::ffi::OsStr], flags: &[String], rust: bool) -> Option<Key> {
        let root = &self.package.root;
        let mut key = Key::default();
        (
            "axiom-adapter-v1",
            env::consts::OS,
            env::consts::ARCH,
            root,
            self.bundled,
            flags,
            &self.recipe.cflags,
            &self.recipe.sources,
            &self.recipe.cargo_staticlib,
        )
            .hash(&mut key);
        fs::read(root.join("native.json")).ok()?.hash(&mut key);
        let mut vars: Vec<_> = env::vars_os()
            .filter(|(k, _)| {
                let k = k.to_string_lossy();
                matches!(
                    k.as_ref(),
                    "PATH"
                        | "CPATH"
                        | "C_INCLUDE_PATH"
                        | "SDKROOT"
                        | "MACOSX_DEPLOYMENT_TARGET"
                        | "DEVELOPER_DIR"
                        | "CC"
                        | "CFLAGS"
                        | "AR"
                        | "CXX"
                        | "CXXFLAGS"
                ) || (rust && (k.starts_with("RUST") || k.starts_with("CARGO_")))
            })
            .collect();
        vars.sort();
        vars.hash(&mut key);
        for tool in tools {
            let path = env::split_paths(&env::var_os("PATH")?)
                .map(|p| root.join(p).join(tool))
                .find(|p| p.is_file())?;
            let meta = path.metadata().ok()?;
            (path, meta.len(), meta.modified().ok()?).hash(&mut key);
        }
        if !rust {
            for source in &self.recipe.sources {
                root.join(source).canonicalize().ok()?.hash(&mut key);
            }
        }
        if rust {
            // Path dependencies have no content hash in Cargo.lock and may
            // live outside the package tree. Let Cargo rebuild those adapters.
            let lock: toml::Table =
                toml::from_str(&fs::read_to_string(root.join("Cargo.lock")).ok()?).ok()?;
            if lock
                .get("package")?
                .as_array()?
                .iter()
                .filter(|package| package.get("source").is_none())
                .count()
                != 1
            {
                return None;
            }
            for tool in ["rustc", "cargo"] {
                run(Command::new(tool).current_dir(root).arg("-Vv"))
                    .ok()?
                    .hash(&mut key);
            }
            hash_package(root, &mut key).ok()?;
        }
        Some(key)
    }
}

// Use Hash's length framing for lists, paths and byte strings.
#[derive(Default, Clone)]
struct Key(Sha256);
impl Hasher for Key {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
    fn finish(&self) -> u64 {
        u64::from_le_bytes(self.0.clone().finalize()[..8].try_into().unwrap())
    }
}
impl Key {
    fn digest(self) -> String {
        format!("{:x}", self.0.finalize())
    }
}

fn hash_package(dir: &Path, key: &mut Key) -> io::Result<()> {
    let mut files = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    files.sort_by_key(|f| f.file_name());
    for file in files {
        if file.file_name() == "target" || file.file_name() == ".git" {
            continue;
        }
        let path = file.path();
        path.hash(key);
        let ty = file.file_type()?;
        if ty.is_dir() {
            hash_package(&path, key)?;
        } else if ty.is_file() {
            fs::read(path)?.hash(key);
        } else {
            return Err(io::ErrorKind::Unsupported.into());
        }
    }
    Ok(())
}

// GCC and Clang emit Make prerequisites, including headers outside the package.
fn header_paths(root: &Path, file: &Path) -> Option<Vec<PathBuf>> {
    let text = fs::read_to_string(file).ok()?.replace("\\\n", " ");
    let list = text.strip_prefix("axiom:")?.replace("$$", "$");
    // Only accept Make escaping for spaces. Unknown syntax disables reuse.
    if list.trim().is_empty() || list.replace("\\ ", "").contains(['\'', '"', '#', '\\']) {
        return None;
    }
    Some(
        shlex::split(&list)?
            .into_iter()
            .map(|p| root.join(p))
            .collect(),
    )
}

fn publish(path: &Path, source: &mut impl io::Read) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    io::copy(source, &mut temp)?;
    temp.persist(path)?;
    Ok(())
}

// The dependency index is only a hint. Rehash its files before choosing an
// immutable archive, so simultaneous builds with different headers cannot alias.
fn cached(
    kind: &str,
    key: Option<Key>,
    build: impl FnOnce(&mut Option<Vec<PathBuf>>) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    let Some((home, key)) = env::var_os("HOME")
        .filter(|h| Path::new(h).is_absolute())
        .zip(key)
    else {
        return build(&mut None);
    };
    let cache = PathBuf::from(home).join(".cache/axiom/adapters");
    let index = cache.join(format!("{}-{kind}.json", key.clone().digest()));
    let archive = |files: &[PathBuf]| -> Option<PathBuf> {
        let mut hash = key.clone();
        for path in files {
            path.hash(&mut hash);
            fs::read(path).ok()?.hash(&mut hash);
        }
        Some(cache.join(format!("{}-{kind}.a", hash.digest())))
    };
    if let Some((files, size)) = fs::read(&index)
        .ok()
        .and_then(|b| serde_json::from_slice::<(Vec<PathBuf>, u64)>(&b).ok())
    {
        if let Some(path) = archive(&files).filter(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && size > 8 && m.len() == size)
        }) {
            return Ok(path);
        }
    }
    let started = std::time::SystemTime::now();
    let mut deps = Some(Vec::new());
    let local = build(&mut deps)?;
    let save = || -> Option<()> {
        let mut files = deps?;
        files.sort();
        files.dedup();
        // Avoid attributing an object to a header edited during compilation.
        for file in &files {
            if file.metadata().ok()?.modified().ok()? >= started {
                return None;
            }
        }
        let path = archive(&files)?;
        fs::create_dir_all(&cache).ok()?;
        publish(&path, &mut fs::File::open(&local).ok()?).ok()?;
        let size = local.metadata().ok()?.len();
        publish(
            &index,
            &mut serde_json::to_vec(&(files, size)).ok()?.as_slice(),
        )
        .ok()
    };
    save();
    Ok(local)
}

fn run(cmd: &mut Command) -> Result<String, String> {
    let output = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{cmd:?} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn pkg_config_path() -> Result<Option<OsString>, String> {
    if !cfg!(target_os = "macos") {
        return Ok(None);
    }
    let Ok(prefix) = run(Command::new("brew").arg("--prefix")) else {
        return Ok(None);
    };
    let opt = Path::new(prefix.trim()).join("opt");
    let mut paths = env::var_os("PKG_CONFIG_PATH")
        .map(|s| env::split_paths(&s).collect::<Vec<_>>())
        .unwrap_or_default();
    for formula in [
        "icu4c",
        "curl",
        "libpq",
        "openssl",
        "openssl@3",
        "sqlite",
        "hiredis",
        "llhttp",
        "libnghttp2",
    ] {
        let path = opt.join(formula).join("lib/pkgconfig");
        if path.is_dir() {
            paths.push(path);
        }
    }
    env::join_paths(paths).map(Some).map_err(|e| e.to_string())
}

impl Plan {
    pub(super) fn names(&self) -> Vec<&str> {
        self.0.iter().map(|a| a.package.name.as_str()).collect()
    }
}
