//! Native adapters are executable code. Resolve and authorize the entire graph
//! before starting any compiler, Cargo build script, or pkg-config invocation.
use crate::frontend::resolve::{Resolution, ResolvedPackage};
use serde::Deserialize;
use std::env;
use std::ffi::OsString;
use std::fs;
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
        let cflags = flags("--cflags")?;
        for (index, src) in recipe.sources.iter().enumerate() {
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
            let obj = dir.join(format!("{index}.o"));
            let mut cc = Command::new(env::var_os("CC").unwrap_or_else(|| "cc".into()));
            cc.current_dir(root)
                .arg("-O2")
                .args(&recipe.cflags)
                .args(&cflags);
            if debug {
                cc.args([
                    "-gdwarf-5",
                    "-fno-omit-frame-pointer",
                    "-fno-optimize-sibling-calls",
                ]);
            }
            run(cc.arg("-c").arg(source).arg("-o").arg(&obj))?;
            inputs.push(obj.into());
        }
        if let Some(name) = &recipe.cargo_staticlib {
            if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return Err(format!("invalid cargo_staticlib: {name}"));
            }
            // Keep foreign builds out of the compiler checkout's trusted Cargo cache.
            let target = if self.bundled {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("target/adapters")
                    .join(&self.package.name)
            } else {
                dir.to_path_buf()
            };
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
