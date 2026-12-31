#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use axiom::{check::check_module, parser::parse_module};
use serde_json::Value;
use std::{collections::BTreeSet, fs, path::Path, process::Command};

const ID: &str = "TYPE_MISMATCH";
const GUIDE: &str = "module guide\n/// Returns its input.\npub fn identity(x: u64) -> u64 { x }";

fn cli(root: &Path, args: &[&str], success: bool) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.args(args);
    let (status, out, err) = process::run(command, root);
    assert!(
        status.code().is_some() && status.success() == success,
        "{args:?}: {status}\n{err}\n{out}"
    );
    if !success && !args.contains(&"--json") {
        return format!("{out}{err}");
    }
    out
}

fn json(root: &Path, args: &[&str]) -> Value {
    let out = cli(root, args, true);
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: {e}\n{out}"))
}

#[test]
fn explain_lookup_and_explicit_diagnostic_agree() {
    let root = temp::temp_folder();
    let entry = json(&root, &["explain", ID, "--json"]);
    assert_eq!(entry["schema"], "axiom.diagnostic.v1");
    assert_eq!(entry["id"], ID);
    let text = cli(&root, &["explain", ID], true);
    assert!(text.contains(ID), "{text}");
    for field in ["summary", "fix"] {
        let value = entry[field].as_str().unwrap();
        assert!(!value.trim().is_empty(), "{entry}");
        assert!(text.contains(value), "{text}");
    }

    // An existing directory can have the same name as a diagnostic.
    fs::create_dir(root.join(ID)).unwrap();
    fs::write(root.join(ID).join("main.ax"), GUIDE).unwrap();
    assert_eq!(
        json(&root, &["explain", "--diagnostic", ID, "--json"]),
        entry
    );
    assert_eq!(cli(&root, &["explain", "--diagnostic", ID], true), text);
    let file = format!("{ID}/main.ax");
    for path in [ID, file.as_str()] {
        let report = json(&root, &["explain", path, "--json"]);
        assert_eq!(report["functions"][0]["fn"], "identity", "{report}");
        assert!(report["summary"]["exprs_optimized"].is_number(), "{report}");
    }
}

#[test]
fn explain_rejects_unknown_diagnostics() {
    let root = temp::temp_folder();
    let unknown = "NO_SUCH_DIAGNOSTIC";
    let text = cli(&root, &["explain", unknown], false);
    assert!(text.contains(unknown), "{text}");
    for args in [
        &["explain", unknown, "--json"][..],
        &["explain", "--diagnostic", unknown, "--json"],
    ] {
        let out = cli(&root, args, false);
        let error: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(error["schema"], "axiom.diagnostic.v1", "{out}");
        assert_eq!(error["id"], unknown, "{out}");
        assert!(error["error"].as_str().unwrap().contains(unknown), "{out}");
    }
}

#[test]
fn explain_lists_codes_emitted_by_the_checker() {
    let root = temp::temp_folder();
    let list = json(&root, &["explain", "--list", "--json"]);
    assert_eq!(list["schema"], "axiom.diagnostic.v1");
    let mut ids = BTreeSet::new();
    for entry in list["diagnostics"].as_array().unwrap() {
        let id = entry["id"].as_str().unwrap();
        assert!(ids.last().is_none_or(|previous| *previous < id), "{entry}");
        assert!(!id.is_empty() && ids.insert(id), "{entry}");
        for field in ["summary", "fix"] {
            assert!(!entry[field].as_str().unwrap().trim().is_empty(), "{entry}");
        }
    }
    assert!(ids.contains("DOC_MISSING"));
    let text = cli(&root, &["explain", "--list"], true);
    assert!(ids.contains(ID) && text.contains(ID), "missing {ID}");
    for item in [
        "fn f() -> u64 { missing }",
        "fn f() -> u64 { true }",
        "fn f() uses { Clok } {}",
        "fn f() { let mut x = 3; (x == 1); }",
        "fn f() -> u64 { match Some(5) { None => 0 } }",
        "fn f(x: u64) -> u64 requires { f(x) > 0 } { 1 }",
    ] {
        let module = parse_module(&format!("module m\n{item}")).unwrap();
        let check = check_module(&module);
        assert!(check.has_errors(), "{item}: {check:?}");
        for diagnostic in check.diagnostics {
            let code = diagnostic.code.as_str();
            assert!(ids.contains(code), "missing {code} in JSON for {item}");
            assert!(text.contains(code), "missing {code} in text for {item}");
        }
    }
}

#[test]
fn doc_exports_existing_directories_named_like_subcommands() {
    for name in ["coverage", "check", "drift"] {
        let root = temp::temp_folder();
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("main.ax"), GUIDE).unwrap();

        cli(&root, &["doc", name, "-o", "site"], true);
        let html = fs::read_to_string(root.join("site/index.html")).unwrap();
        assert!(html.contains("identity"), "{name}: {html}");

        let index = json(&root, &["doc", name, "--json"]);
        assert_eq!(index["schema"], "axiom.doc.v1", "{name}: {index}");
        assert!(
            index["symbols"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["path"] == "guide::identity"),
            "{name}: {index}"
        );
    }
}
