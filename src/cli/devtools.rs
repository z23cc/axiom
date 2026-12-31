use super::{apidoc, microbench, runner};
use std::path::{Path, PathBuf};

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct TestOptions {
    pub jit: bool,
    pub sandbox: bool,
    pub incremental: bool,
    pub filter: Option<String>,
    pub tags: Vec<String>,
    pub jobs: usize,
    pub json: Option<PathBuf>,
    pub junit: Option<PathBuf>,
    pub lcov: Option<PathBuf>,
}

// Consume values together with their flags. An inline value can itself look like a switch.
pub(super) fn dispatch(cmd: &str, path: &Path, args: &[String]) -> Result<(), String> {
    if cmd == "doc"
        && matches!(path.to_str(), Some("coverage" | "check" | "drift"))
        && args
            .first()
            .is_some_and(|s| !s.starts_with('-') || s == "--stdlib")
    {
        return super::doc_quality::run(path.to_str().unwrap(), &args[0], &args[1..]);
    }
    if cmd == "doc" && args.first().is_some_and(|v| !v.starts_with('-')) {
        return super::doc_query::run(path.to_str().unwrap(), &args[0], &args[1..]);
    }
    let mut opts = TestOptions {
        jobs: 1,
        ..Default::default()
    };
    let mut out = Path::new("target/doc");
    let mut docs = apidoc::Options::default();
    let (mut warmup, mut samples, mut iterations) = (5, 30, 100);
    let mut json = false;
    let mut verify = false;
    let mut words = args.iter().map(String::as_str);
    while let Some(flag) = words.next() {
        let mut value = || words.next().expect("validated by options::arrange");
        match flag {
            "--jit" => opts.jit = true,
            "--sandbox" => opts.sandbox = true,
            "--incremental" => opts.incremental = true,
            "--filter" => opts.filter = Some(value().into()),
            "--tag" => opts.tags.push(value().into()),
            "--jobs" => opts.jobs = value().parse().unwrap(),
            "--json" if cmd != "test" => json = true,
            "--json" => opts.json = Some(value().into()),
            "--junit" => opts.junit = Some(value().into()),
            "--lcov" => opts.lcov = Some(value().into()),
            "-o" => out = Path::new(value()),
            "--verify" => verify = true,
            "--test" => docs.test = true,
            "--public-only" => docs.public_only = true,
            "--deny-missing-docs" => docs.deny_missing = true,
            "--micro" => (),
            "--warmup" => warmup = value().parse().unwrap(),
            "--samples" => samples = value().parse().unwrap(),
            "--iterations" => iterations = value().parse().unwrap(),
            _ => unreachable!("validated by options::arrange"),
        }
    }
    match cmd {
        "doc" if json => super::doc_query::export(path, docs.public_only, verify),
        "doc" => apidoc::run(path, out, docs),
        "bench" => microbench::run(
            path,
            opts.filter.as_deref(),
            warmup,
            samples,
            iterations,
            json,
        ),
        "test" if opts.sandbox => runner::sandbox_tests(path, &opts),
        "test" => runner::run_axiom_tests(path, &opts),
        _ => unreachable!(),
    }
}

pub(super) fn destination(path: &Path) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .ok_or_else(|| format!("expected a file: {}", path.display()))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    parent
        .canonicalize()
        .map(|dir| dir.join(name))
        .map_err(|e| format!("{}: {e}", path.display()))
}

// Rename a fresh file so a pre-existing link cannot truncate another file.
pub(super) fn publish(path: &Path, contents: &str) -> Result<(), String> {
    let target = destination(path)?;
    let scratch = crate::util::own_folder::Scratch::under(target.parent().unwrap().to_owned())?;
    let staged = scratch.path().join("report");
    std::fs::write(&staged, contents)
        .and_then(|_| std::fs::rename(staged, target))
        .map_err(|e| format!("{}: {e}", path.display()))
}
