//! Programs that have the same value on every engine, or that no engine runs.
use crate::support::cli;

#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
pub const ENGINES: &[&[&str]] = &[&["run"], &["run", "--jit"]];
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
)))]
pub const ENGINES: &[&[&str]] = &[&["run"]];

pub fn runs(source: &str, engines: &[&[&str]], value: &str) {
    for args in engines {
        let (out, _) = cli(source, args, 0);
        assert!(
            out.trim_end().ends_with(&format!(" {value}")),
            "{args:?}: {source}\n{out}"
        );
    }
}

/// The report of `axiom check`, which has an error `code`.
#[allow(dead_code)] // Not every test file has a program that is refused.
pub fn refused(source: &str, code: &str) -> String {
    let (out, _) = cli(source, &["check"], 2);
    assert!(out.contains(&format!("[{code}]")), "{source}\n{out}");
    out
}
