//! `axiom pkg` audits what the loader can link, `axiom init` writes a package that the other
//! commands accept, and the package hash changes with the meaning of the package.
#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;
use temp::{temp_folder, TempPath};

/// Exit code, stdout and stderr of `axiom`, which runs in a folder of its own.
fn axiom(args: &[&str]) -> (Option<i32>, String, String) {
    let cwd = temp_folder();
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(args);
    let (status, out, err) = process::run(command, &cwd);
    (status.code(), out, err)
}

fn write(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

fn folder(files: &[(&str, &str)]) -> TempPath {
    let root = temp_folder();
    write(&root, files);
    root
}

/// The report of `axiom pkg --json`. The exit code agrees with `passed`.
fn audit(dir: &Path) -> Value {
    let (code, out, err) = axiom(&["pkg", dir.to_str().unwrap(), "--json"]);
    let report: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    let expected = if report["passed"] == true { 0 } else { 2 };
    assert_eq!(code, Some(expected), "{out}{err}");
    report
}

/// Whether the report has a violation with this code, package and symbol.
fn has(report: &Value, code: &str, package: &str, symbol: &str) -> bool {
    report["violations"].as_array().unwrap().iter().any(|v| {
        v["code"] == code && v["package"] == package && (symbol.is_empty() || v["symbol"] == symbol)
    })
}

fn manifest(name: &str, rest: &str) -> String {
    format!("[package]\nname = \"{name}\"\nentry = \"src/main.ax\"\n\n{rest}\n")
}

const CONSOLE: &str = "[capabilities]\nallow = [\"Console\"]";
const LEAK: &str =
    "fn leak() -> u64 uses { Fs } { let s = Fs.read_text(\"/etc/hosts\"); Str.len(s) }";
const CLEAN: &str = "module demo\nfn main() -> u64 { 1 }\n";
const DENIED: &str = "CAPABILITY_SANDBOX_VIOLATION";

/// The package is in `app/`. Each row has its manifest after `[package]`, its `src/main.ax`, the
/// other files, and the code, package and symbol of a violation.
#[test]
fn a_denied_capability_is_found_wherever_the_loader_can_reach() {
    let reads = format!("module demo\n{LEAK}\nfn main() -> u64 uses {{ Fs }} {{ leak() }}\n");
    let calls = "module demo\nimport lib;\nfn main() -> u64 uses { Fs } { lib::leak() }\n";
    let lib = format!("module lib\npub {LEAK}\n");
    let evil = format!("module evil\npub {LEAK}\n");
    let grants = "[package]\nname = \"lib\"\n\n[capabilities]\nallow = [\"Console\", \"Fs\"]\n";
    let dependency = |spec: &str| format!("{CONSOLE}\n[dependencies]\nlib = {spec}");
    let long = dependency("{ path = \"../lib\" }");
    let short = dependency("\"../lib\"");
    let file = dependency("\"../lib.ax\"");
    let through = "module a\nimport b;\npub fn f() -> u64 uses { Fs } { b::leak() }\n";
    let calls_a = "module demo\nimport a;\nfn main() -> u64 uses { Fs } { a::f() }\n";
    let b = format!("module b\npub {LEAK}\n");
    let method = "module demo\nstruct R { x: u64 }\nimpl R { fn leak(self) -> u64 uses { Fs } { let s = Fs.read_text(\"/etc/hosts\"); Str.len(s) } }\nfn main() -> u64 { 1 }\n";
    let test = "module demo\nfn main() -> u64 { 1 }\ntest \"t\" { let s = Fs.read_text(\"/etc/hosts\"); assert(Str.len(s) > 0); }\n";
    let external = "module demo\nextern fn system(c: str) -> u64;\nfn main() -> u64 { 1 }\n";
    let prints = "module demo\nfn main() -> u64 uses { Console } { Console.print(\"x\"); 1 }\n";
    // A table does not hide the effect that has its name.
    let frees =
        "module demo\ntable Mem { a: u64 }\nfn main() -> u64 uses { Mem } { Mem.freed_bytes() }\n";

    type Row<'a> = (&'a str, &'a str, Vec<(&'a str, &'a str)>, [&'a str; 3]);
    let rows: Vec<Row> = vec![
        (CONSOLE, &reads, vec![], [DENIED, "demo", "leak"]),
        (
            "[capabilities]\nallowed = [\"Console\"]",
            &reads,
            vec![],
            ["UNKNOWN_MANIFEST_KEY", "demo", "capabilities.allowed"],
        ),
        (
            "[capabilities]\nallow = [\n  \"Console\",\n]",
            &reads,
            vec![],
            [DENIED, "demo", "leak"],
        ),
        (
            "[capabilities]\nallow = []",
            prints,
            vec![],
            [DENIED, "demo", "main"],
        ),
        (CONSOLE, frees, vec![], [DENIED, "demo", "main"]),
        (
            "[capabilities]\ndeny = [\"Fs\"]",
            &reads,
            vec![],
            [DENIED, "demo", "leak"],
        ),
        (
            &long,
            calls,
            vec![("lib/lib.ax", &lib), ("lib/axiom.toml", grants)],
            [DENIED, "lib", "leak"],
        ),
        (
            &short,
            calls,
            vec![("lib/lib.ax", &lib)],
            [DENIED, "lib", "leak"],
        ),
        (
            &file,
            calls,
            vec![("lib.ax", &lib)],
            [DENIED, "lib", "leak"],
        ),
        (
            "[capabilities]\nallow = [\"Console\"]\n[dependencies]\na = \"../a\"",
            calls_a,
            vec![
                ("a/a.ax", through),
                ("a/axiom.toml", "[dependencies]\nb = \"../b\"\n"),
                ("b/b.ax", &b),
            ],
            [DENIED, "b", "leak"],
        ),
        (&long, CLEAN, vec![], ["MISSING_DEPENDENCY", "demo", "lib"]),
        (CONSOLE, method, vec![], [DENIED, "demo", "R.leak"]),
        (CONSOLE, test, vec![], [DENIED, "demo", "t"]),
        (CONSOLE, external, vec![], [DENIED, "demo", "system"]),
        (
            CONSOLE,
            CLEAN,
            vec![("app/deps/evil.ax", &evil)],
            [DENIED, "demo", "leak"],
        ),
        (
            CONSOLE,
            CLEAN,
            vec![("app/target/evil.ax", &evil)],
            [DENIED, "demo", "leak"],
        ),
        (
            CONSOLE,
            CLEAN,
            vec![("app/.hidden/evil.ax", &evil)],
            [DENIED, "demo", "leak"],
        ),
    ];
    let mut wrong = Vec::new();
    for (row, (rest, main, others, [code, package, symbol])) in rows.into_iter().enumerate() {
        let root = folder(&others);
        let toml = manifest("demo", rest);
        write(
            &root,
            &[("app/axiom.toml", &toml), ("app/src/main.ax", main)],
        );
        let report = audit(&root.join("app"));
        if report["passed"] != false || !has(&report, code, package, symbol) {
            wrong.push(format!(
                "row {row}: no {code} {package}::{symbol} in {report}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_package_that_keeps_its_limits_passes() {
    let toml = manifest(
        "demo",
        &format!("{CONSOLE}\n[dependencies]\nlib = \"../lib\""),
    );
    let main = "module demo\nimport util as u;\nimport lib;\nstruct R { x: u64 }\nimpl R { fn get(self) -> u64 { self.x } }\ntable T { a: u64 }\nfn main() -> u64 uses { Console, T } { let _k = T.insert(u::one()); let r = new R { x: lib::two() }; Console.print(\"n\", r.get()); T.len() }\ntest \"pure\" { assert(u::one() == 1); }\n";
    let root = folder(&[
        ("app/axiom.toml", &toml),
        ("app/src/main.ax", main),
        (
            "app/src/util.ax",
            "module util\npub fn one() -> u64 { 1 }\n",
        ),
        ("lib/lib.ax", "module lib\npub fn two() -> u64 { 2 }\n"),
    ]);
    let report = audit(&root.join("app"));
    assert_eq!(report["passed"], true, "{report}");
    assert_eq!(report["files_checked"], 3, "{report}");
    assert_eq!(report["deps_checked"], 1, "{report}");
}

#[test]
fn the_audit_goes_behind_symbolic_links_and_ends() {
    let evil = format!("module evil\npub {LEAK}\n");
    let toml = manifest("demo", CONSOLE);
    let root = folder(&[
        ("app/axiom.toml", &toml),
        ("app/src/main.ax", CLEAN),
        ("outside/evil.ax", &evil),
    ]);
    let app = root.join("app");
    std::os::unix::fs::symlink(&app, app.join("loop")).unwrap();
    assert_eq!(audit(&app)["passed"], true);
    std::os::unix::fs::symlink(root.join("outside"), app.join("linked")).unwrap();
    let report = audit(&app);
    assert!(has(&report, DENIED, "demo", "leak"), "{report}");
}

#[test]
fn a_package_without_a_source_file_does_not_pass() {
    let toml = manifest("demo", "[dependencies]\nlib = \"lib\"");
    let root = folder(&[
        ("empty/axiom.toml", "[package]\nname = \"empty\"\n"),
        ("app/axiom.toml", &toml),
        ("app/src/main.ax", CLEAN),
        ("app/lib/README.md", "nothing\n"),
    ]);
    let report = audit(&root.join("empty"));
    assert!(has(&report, "LOAD_ERROR", "empty", ""), "{report}");
    let report = audit(&root.join("app"));
    assert!(has(&report, "LOAD_ERROR", "lib", ""), "{report}");
}

#[test]
fn init_gives_an_odd_folder_name_a_package_that_works() {
    let folders = [
        "fresh",
        "std_math",
        "my-app",
        "9lives",
        "a.b",
        "fn",
        "struct",
        "has space",
        "q\"x",
        "日本",
        "util",
    ];
    let mut wrong = Vec::new();
    for name in folders {
        let root = temp_folder();
        let dir = root.join(name);
        let dir = dir.to_str().unwrap();
        for command in ["init", "check", "test", "run", "pkg"] {
            let (code, out, err) = axiom(&[command, dir]);
            if code != Some(0) {
                wrong.push(format!("{command} '{name}': {code:?}\n{out}{err}"));
                break;
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_refused_init_writes_nothing() {
    let names = [
        "9lives",
        "a.b",
        "fn",
        "has space",
        "q\"x",
        "日本",
        "util",
        "std_math",
        "a\"\n[capabilities]\n",
        "",
    ];
    let mut wrong = Vec::new();
    for name in names {
        let root = temp_folder();
        let dir = root.join("app");
        let (code, out, err) = axiom(&["init", dir.to_str().unwrap(), "--name", name]);
        // An option without a value is an error of usage.
        let expected = if name.is_empty() { 2 } else { 1 };
        if code != Some(expected) || !err.starts_with("axiom init: ") || dir.exists() {
            let written = dir.exists();
            wrong.push(format!(
                "--name {name:?}: {code:?}, folder {written}\n{out}{err}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The hash of the package with these files, in a new folder.
fn hash(files: &[(&str, &str)]) -> String {
    let report = audit(&folder(files));
    report["csg_hash"].as_str().unwrap().to_owned()
}

#[test]
fn the_package_hash_changes_with_the_meaning_and_only_with_it() {
    let toml = manifest("demo", "");
    let main = "module demo\nimport safe;\nfn main() -> u64 { safe::f() }\n";
    let safe = "module safe\npub fn f() -> u64 { 1 }\n";
    let base = [
        ("axiom.toml", toml.as_str()),
        ("src/main.ax", main),
        ("src/safe.ax", safe),
        ("src/evil.ax", "module evil\npub fn f() -> u64 { 1 }\n"),
        ("deps/d.ax", "module d\nfn g() -> u64 { 3 }\n"),
        (
            "src/more.ax",
            "module more\nstruct A { priv x: u64 }\nextern fn e(c: str) -> u64 uses { Ffi };\nfn s() -> str { let x = 5; f\"{{x}}\" }\n",
        ),
    ];
    let with = |name: &str, text: &str| {
        let mut files = base.to_vec();
        files.retain(|f| f.0 != name);
        files.push((name, text));
        hash(&files)
    };
    let original = hash(&base);
    let commented = "// a comment\nmodule   demo\n\nimport safe;\n\nfn main() -> u64 {\n    // another\n    safe::f()\n}\n";
    assert_eq!(hash(&base), original, "another folder");
    assert_eq!(
        with("src/main.ax", commented),
        original,
        "comments and space"
    );

    assert_eq!(original.len(), 1 + 64, "a whole SHA-256: {original}");
    let mut renamed = base.to_vec();
    renamed[3].0 = "src/other.ax";
    assert_ne!(hash(&renamed), original, "a file with another name");

    let more = base[5].1;
    let changes = [
        ("axiom.toml", toml.replace("main.ax", "safe.ax")),
        ("axiom.toml", format!("{toml}{CONSOLE}\n")),
        ("src/main.ax", main.replace("safe;", "evil as safe;")),
        ("src/safe.ax", format!("pure {safe}")),
        ("src/more.ax", more.replace("priv x", "x")),
        ("src/more.ax", more.replace("{ Ffi }", "{}")),
        ("src/more.ax", more.replace("{{x}}", "{x}")),
        ("deps/d.ax", base[4].1.replace('3', "1")),
        ("deps/new.ax", "module new\n".to_owned()),
        ("target/new.ax", "module new\n".to_owned()),
        (".hidden/new.ax", "module new\n".to_owned()),
    ];
    let same: Vec<String> = changes
        .iter()
        .filter(|(name, text)| with(name, text) == original)
        .map(|(name, text)| format!("{name}: {text:?}"))
        .collect();
    assert!(
        same.is_empty(),
        "the hash does not see:\n{}",
        same.join("\n")
    );
}

#[test]
fn a_pinned_dependency_with_a_new_file_no_longer_matches() {
    let lib = [
        ("lib/axiom.toml", "[package]\nname = \"lib\"\n"),
        ("lib/lib.ax", "module lib\npub fn two() -> u64 { 2 }\n"),
    ];
    let root = folder(&lib);
    let pin = audit(&root.join("lib"))["csg_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    let toml = manifest(
        "demo",
        &format!("[dependencies]\nlib = {{ path = \"../lib\", csg_hash = \"{pin}\" }}"),
    );
    write(
        &root,
        &[("app/axiom.toml", &toml), ("app/src/main.ax", CLEAN)],
    );
    let report = audit(&root.join("app"));
    assert_eq!(report["passed"], true, "{report}");

    write(&root, &[("lib/target/new.ax", "module new\n")]);
    let report = audit(&root.join("app"));
    assert!(has(&report, "CSG_HASH_MISMATCH", "lib", "lib"), "{report}");
}

/// `import lib::extra` reads the file next to `lib.ax`. The folder `a` comes before `app` and `z`
/// after it, so the audit sees the dependency once before and once after its user.
#[test]
fn a_dependency_that_is_one_file_has_the_files_next_to_it() {
    for vendor in ["a", "z"] {
        let extra = "module extra\npub fn get() -> u64 { 1 }\n";
        let library = format!("{vendor}/lib.ax");
        let next = format!("{vendor}/extra.ax");
        let root = folder(&[
            (&library, "module lib\npub fn one() -> u64 { 1 }\n"),
            (&next, extra),
            (
                "app/src/main.ax",
                "module demo\nimport lib::extra;\nfn main() -> u64 { extra::get() }\n",
            ),
        ]);
        let app = root.join("app");
        let audit_with = |pin: &str| {
            let spec = format!("lib = {{ path = \"../{library}\", csg_hash = \"{pin}\" }}");
            let rest = format!("{CONSOLE}\n[dependencies]\n{spec}");
            write(&app, &[("axiom.toml", &manifest("demo", &rest))]);
            audit(&app)
        };
        let report = audit_with("#0");
        let message = report["violations"][0]["message"].as_str().unwrap();
        let pin = message.rsplit("computed ").next().unwrap();
        let report = audit_with(pin);
        assert_eq!(report["passed"], true, "{vendor}: {report}");

        write(&root, &[(&next, &extra.replace('1', "999999"))]);
        let report = audit_with(pin);
        let changed = has(&report, "CSG_HASH_MISMATCH", "lib", "lib");
        assert!(changed, "{vendor}: {report}");

        let leaks = format!("{extra}pub {LEAK}\n");
        write(&root, &[(&next, &leaks)]);
        let report = audit_with(pin);
        let denied = has(&report, DENIED, "lib", "leak");
        assert!(denied, "{vendor}: {report}");
    }
}

/// `lib` has the package `sub` in its folder and reaches it with an import alone.
#[test]
fn a_package_in_the_folder_of_another_is_a_part_of_it() {
    let sub = "module helper\npub fn get() -> u64 { 1 }\n";
    let root = folder(&[
        ("lib/axiom.toml", "[package]\nname = \"lib\"\n"),
        (
            "lib/src/lib.ax",
            "module lib\nimport sub::helper;\npub fn val() -> u64 { helper::get() }\n",
        ),
        ("lib/sub/axiom.toml", "[package]\nname = \"sub\"\n"),
        ("lib/sub/helper.ax", sub),
        (
            "app/src/main.ax",
            "module demo\nimport lib;\nfn main() -> u64 { lib::val() }\n",
        ),
        ("mid/mid.ax", "module mid\n"),
        (
            "mid/axiom.toml",
            "[capabilities]\ndeny = [\"Fs\"]\n[dependencies]\nlib = \"../lib\"\n",
        ),
    ]);
    let app = root.join("app");
    let report = audit(&root.join("lib"));
    let pin = report["csg_hash"].as_str().unwrap();
    let pinned = format!("[dependencies]\nlib = {{ path = \"../lib\", csg_hash = \"{pin}\" }}\n");
    write(&app, &[("axiom.toml", &manifest("demo", &pinned))]);
    assert_eq!(audit(&app)["passed"], true);

    write(&root, &[("lib/sub/helper.ax", &sub.replace('1', "999999"))]);
    let report = audit(&app);
    assert!(has(&report, "CSG_HASH_MISMATCH", "lib", "lib"), "{report}");

    // The limits of a second way to `lib` hold for `sub` too.
    let leaks = format!("module helper\npub fn get() -> u64 {{ 1 }}\npub {LEAK}\n");
    let both = "[dependencies]\nlib = \"../lib\"\nmid = \"../mid\"\n";
    write(
        &root,
        &[
            ("lib/sub/helper.ax", &leaks),
            ("app/axiom.toml", &manifest("demo", both)),
        ],
    );
    let report = audit(&app);
    assert!(has(&report, DENIED, "sub", "leak"), "{report}");
}
