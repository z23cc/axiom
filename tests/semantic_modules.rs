#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use axiom::ai::semantic::{CommitError, Transaction, Workspace};
use axiom::patch::PatchOp;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};

// The import path, alias and declared module deliberately have different names.
const ENTRY: &str = "module app
import deps::left as l;
import right;
fn total() -> u64 { l::amount() + right::amount() }
";

fn files(left: u64, right: u64) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("main.ax".into(), ENTRY.into()),
        (
            "deps/left.ax".into(),
            format!("module alpha\npub fn amount() -> u64 {{ {left} }}\n"),
        ),
        (
            "right.ax".into(),
            format!("module beta\npub fn amount() -> u64 {{ {right} }}\n"),
        ),
    ])
}

fn replace(name: &str, body: &str) -> PatchOp {
    PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: body.into(),
    }
}

fn edit(workspace: &Workspace, name: &str, body: &str) -> Transaction {
    let mut tx = workspace.begin();
    tx.patch(replace(name, body)).unwrap();
    tx
}

#[test]
fn same_named_functions_in_aliased_dependencies_merge_independently() {
    let workspace = Workspace::from_files("main.ax".into(), files(1, 2)).unwrap();
    let base = workspace.snapshot();
    let mut left = workspace.begin();
    for name in ["amount", "l::amount", "left::amount"] {
        assert_eq!(base.version(name), None);
        assert!(left.observe(name).is_err());
        assert!(left.patch(replace(name, "{ 9 }")).is_err());
    }
    assert_eq!(left.files(), base.files());
    left.patch(replace("alpha::amount", "{ 111 }")).unwrap();
    let right = edit(&workspace, "beta::amount", "{ 22 }");
    assert_eq!(left.files(), &files(111, 2));
    assert_eq!(right.files(), &files(1, 22));
    assert_eq!(workspace.snapshot().files(), &files(1, 2));

    let first = workspace.commit(left).unwrap();
    let merged = workspace.commit(right).unwrap();
    assert_eq!(base.files(), &files(1, 2));
    assert_eq!(first.files(), &files(111, 2));
    assert_eq!(first.version("beta::amount"), Some(0));
    assert_eq!(merged.files(), &files(111, 22));
    assert_eq!(merged.version("alpha::amount"), Some(1));
    assert_eq!(merged.version("beta::amount"), Some(2));
    assert_eq!(merged.version("total"), Some(0));
    assert_eq!(merged.version("app::total"), Some(0));
}

#[test]
fn stale_merge_rechecks_the_entry_contract_over_both_dependencies() {
    let mut sources = files(0, 0);
    sources.insert(
        "main.ax".into(),
        ENTRY.replace("-> u64", "-> u64 ensures |r| { r <= 1 }"),
    );
    let workspace = Workspace::from_files("main.ax".into(), sources).unwrap();
    let left = edit(&workspace, "alpha::amount", "{ 1 }");
    let right = edit(&workspace, "beta::amount", "{ 1 }");
    let winner = workspace.commit(left).unwrap();
    assert!(matches!(
        workspace.commit(right),
        Err(CommitError::Rejected(_))
    ));
    let head = workspace.snapshot();
    assert_eq!(head.files(), winner.files());
    assert_eq!(head.revision(), 1);
    assert_eq!(head.version("beta::amount"), Some(0));
    assert_eq!(head.version("app::total"), Some(0));
}

#[test]
fn axiom_lock_protects_an_imported_contract_helper_even_for_an_equivalent_edit() {
    let mut sources = files(1, 1);
    sources.insert(
        "main.ax".into(),
        "module app
import deps::left as l;
import right;
fn total() -> u64 ensures |r| { r <= l::amount() } { right::amount() }
"
        .into(),
    );
    let workspace = Workspace::from_files("main.ax".into(), sources).unwrap();
    let equivalent = "{ let n: u64 = 1; n }";
    let mut tx = edit(&workspace, "beta::amount", equivalent);
    let before = tx.files().clone();
    assert!(tx.patch(replace("alpha::amount", equivalent)).is_err());
    assert_eq!(tx.files(), &before);
    let head = workspace.commit(tx).unwrap();
    assert_eq!(head.files(), &before);
    assert_eq!(head.version("alpha::amount"), Some(0));
    assert_eq!(head.version("beta::amount"), Some(1));
}

#[test]
fn restoring_a_dependency_still_conflicts_with_observers_and_writers() {
    let workspace = Workspace::from_files("main.ax".into(), files(1, 2)).unwrap();
    let mut reader = workspace.begin();
    reader.observe("alpha::amount").unwrap();
    reader.patch(replace("total", "{ 3 }")).unwrap();
    let writer = edit(&workspace, "alpha::amount", "{ 4 }");

    for body in ["{ 5 }", "{ 1 }"] {
        workspace
            .commit(edit(&workspace, "alpha::amount", body))
            .unwrap();
    }
    for stale in [reader, writer] {
        assert!(
            matches!(workspace.commit(stale), Err(CommitError::Conflict { symbol }) if symbol == "alpha::amount")
        );
    }
    let head = workspace.snapshot();
    assert_eq!(head.files(), &files(1, 2));
    assert_eq!(head.revision(), 2);
    assert_eq!(head.version("alpha::amount"), Some(2));
    assert_eq!(head.version("beta::amount"), Some(0));
}

#[test]
fn bare_and_qualified_entry_names_share_a_version() {
    let workspace = Workspace::from_files("main.ax".into(), files(1, 2)).unwrap();
    let mut stale = edit(&workspace, "beta::amount", "{ 5 }");
    stale.observe("app::total").unwrap();
    let head = workspace
        .commit(edit(&workspace, "total", "{ 3 }"))
        .unwrap();
    assert_eq!(head.version("total"), Some(1));
    assert_eq!(head.version("app::total"), Some(1));
    assert!(matches!(
        workspace.commit(stale),
        Err(CommitError::Conflict { .. })
    ));
}

#[test]
fn open_rejects_invalid_paths_missing_entry_and_unreachable_sources() {
    for path in ["/main.ax", "../main.ax", "deps/../main.ax"] {
        let sources =
            BTreeMap::from([(path.into(), "module app\nfn total() -> u64 { 0 }\n".into())]);
        assert!(
            Workspace::from_files(path.into(), sources).is_err(),
            "{path}"
        );
    }
    assert!(Workspace::from_files("absent.ax".into(), files(1, 2)).is_err());
    let mut sources = files(1, 2);
    sources.insert(
        "unused.ax".into(),
        "module unused\nfn f() -> u64 { 0 }\n".into(),
    );
    assert!(Workspace::from_files("main.ax".into(), sources).is_err());
}

#[test]
fn sessions_use_only_supplied_files_and_expose_private_and_published_views() {
    let cwd = temp::temp_folder();
    let mut incomplete = files(1, 2);
    std::fs::write(cwd.join("right.ax"), incomplete.remove("right.ax").unwrap()).unwrap();
    let requests = [
        json!({"op":"open","entry":"main.ax","files":incomplete}),
        json!({"op":"open","entry":"main.ax","files":files(1, 2)}),
        json!({"op":"begin","session":"a"}),
        json!({"op":"patch","session":"a","kind":"replace_body","fn_name":"alpha::amount","code":"{ 9 }"}),
        json!({"op":"read","session":"a"}),
        json!({"op":"head","name":"alpha::amount"}),
        json!({"op":"commit","session":"a"}),
        json!({"op":"head","name":"alpha::amount"}),
    ];
    let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .arg("sessions")
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for request in &requests {
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let replies: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), requests.len());
    assert_eq!(replies[0]["ok"], false, "{}", replies[0]);
    for (request, reply) in requests.iter().zip(&replies).skip(1) {
        assert_eq!(reply["ok"], true, "{request} returned {reply}");
    }
    assert_eq!(replies[4]["files"], json!(files(9, 2)));
    assert_eq!(replies[5]["files"], json!(files(1, 2)));
    assert_eq!(replies[5]["version"], 0);
    assert_eq!(replies[7]["files"], json!(files(9, 2)));
    assert_eq!(replies[7]["version"], 1);
}

#[test]
fn adding_an_entry_function_may_rename_an_imported_parameter() {
    let source = "module app\nimport std_math;\nfn keep() -> u64 { 0 }\n";
    let patch = PatchOp::AddFn {
        fn_src: "fn lo() -> u64 { 1 }".into(),
    };
    let result = axiom::patch::apply_transactional_patch(source, &patch).unwrap();
    assert!(
        result.committed && result.axioms_preserved,
        "{}",
        result.summary
    );
}
