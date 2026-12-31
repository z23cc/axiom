#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use axiom::ai::semantic::protocol::Sessions;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;

const MANIFEST: &str = "[package]\nname = 'app'\nversion = '0.1.0'\nentry = 'src/driver.ax'\n";
const DRIVER: &str = "module app
import prices;
fn total() -> u64 ensures |r| { r <= 2 } { prices::amount() }
fn spare() -> u64 { 7 }
";
const PRICES: &str = "module prices\npub fn amount() -> u64 { 1 }\n";

fn package(root: &Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("axiom.toml"), MANIFEST).unwrap();
    fs::write(root.join("src/driver.ax"), DRIVER).unwrap();
    fs::write(root.join("src/prices.ax"), PRICES).unwrap();
}

fn ok(client: &mut Sessions, request: Value) -> Value {
    let reply = client.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn rejected(client: &mut Sessions, request: Value) {
    let reply = client.handle(&request);
    assert_eq!(reply["ok"], false, "{request} returned {reply}");
    assert!(reply["error"]["code"].is_string(), "{reply}");
}

fn open(root: &Path) -> Sessions {
    let mut client = Sessions::default();
    let opened = ok(&mut client, json!({"op":"open_workspace","root":root}));
    assert_eq!(opened["entry"], "src/driver.ax");
    assert_eq!(opened["revision"], 0);
    let head = ok(&mut client, json!({"op":"head"}));
    assert_eq!(opened["digest"], head["digest"]);
    client
}

fn replace(name: &str, code: &str) -> Value {
    json!({"op":"patch","session":"a","kind":"replace_body","fn_name":name,"code":code})
}

#[test]
fn disk_edits_recheck_callers_and_flush_only_the_committed_changes() {
    let root = temp::temp_folder();
    package(&root);
    let mut client = open(&root);
    let prices = root.join("src/prices.ax");
    ok(&mut client, json!({"op":"begin","session":"a"}));
    let patch = ok(&mut client, replace("prices::amount", "{ 2 }"));
    assert!(patch["cache_hits"].as_u64().unwrap() > 0, "{patch}");
    // This edit type checks, but violates total's contract in the entry module.
    rejected(&mut client, replace("prices::amount", "{ 3 }"));
    let expected = PRICES.replace("{ 1 }", "{ 2 }");
    let draft = ok(&mut client, json!({"op":"read","session":"a"}));
    assert_eq!(draft["files"]["src/prices.ax"], expected);
    assert_eq!(ok(&mut client, json!({"op":"flush"}))["written"], json!([]));
    assert_eq!(fs::read_to_string(&prices).unwrap(), PRICES);

    let commit = ok(&mut client, json!({"op":"commit","session":"a"}));
    assert_eq!(fs::read_to_string(&prices).unwrap(), PRICES);
    rejected(&mut client, json!({"op":"flush","expected_head":0}));
    assert_eq!(fs::read_to_string(&prices).unwrap(), PRICES);
    let flushed = ok(&mut client, json!({"op":"flush","expected_head":1}));
    assert_eq!(flushed["revision"], 1);
    assert_eq!(flushed["digest"], commit["digest"]);
    assert_eq!(flushed["written"], json!(["src/prices.ax"]));
    assert_eq!(fs::read_to_string(&prices).unwrap(), expected);
    assert_eq!(
        fs::read_to_string(root.join("src/driver.ax")).unwrap(),
        DRIVER
    );
    assert_eq!(ok(&mut client, json!({"op":"flush"}))["written"], json!([]));
    let mut reopened = open(&root);
    assert_eq!(
        ok(&mut reopened, json!({"op":"head"}))["digest"],
        commit["digest"]
    );
}

#[test]
fn locked_dependency_is_readable_but_cannot_be_edited_or_silently_relocked() {
    let folder = temp::temp_folder();
    let root = folder.join("app");
    let dep = folder.join("prices");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(dep.join("src")).unwrap();
    fs::write(
        root.join("axiom.toml"),
        format!("{MANIFEST}[dependencies]\nprices = {{ path = '../prices' }}\n"),
    )
    .unwrap();
    fs::write(root.join("src/driver.ax"), DRIVER).unwrap();
    fs::write(
        dep.join("axiom.toml"),
        "[package]\nname = 'prices'\nversion = '1.0.0'\n",
    )
    .unwrap();
    let library = dep.join("src/lib.ax");
    fs::write(&library, PRICES).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args(["pkg", "resolve"])
        .arg(&root)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let lock = root.join("axiom.lock");
    let original = fs::read(&lock).unwrap();

    let mut client = open(&root);
    ok(&mut client, json!({"op":"begin","session":"a"}));
    ok(
        &mut client,
        json!({"op":"symbol","session":"a","name":"prices::amount"}),
    );
    ok(&mut client, replace("spare", "{ 8 }"));
    rejected(&mut client, replace("prices::amount", "{ 2 }"));
    ok(&mut client, json!({"op":"commit","session":"a"}));
    let flushed = ok(&mut client, json!({"op":"flush"}));
    assert_eq!(flushed["written"], json!(["src/driver.ax"]));
    assert_eq!(
        fs::read_to_string(root.join("src/driver.ax")).unwrap(),
        DRIVER.replace("{ 7 }", "{ 8 }")
    );
    assert_eq!(fs::read_to_string(&library).unwrap(), PRICES);
    assert_eq!(fs::read(&lock).unwrap(), original);

    fs::write(&library, PRICES.replace("{ 1 }", "{ 2 }")).unwrap();
    rejected(
        &mut Sessions::default(),
        json!({"op":"open_workspace","root":root}),
    );
    assert_eq!(fs::read(&lock).unwrap(), original);
}

#[test]
fn external_edit_blocks_the_whole_flush_and_preserves_the_head() {
    let root = temp::temp_folder();
    package(&root);
    let mut client = open(&root);
    ok(&mut client, json!({"op":"begin","session":"a"}));
    ok(&mut client, replace("spare", "{ 8 }"));
    ok(&mut client, replace("prices::amount", "{ 2 }"));
    let commit = ok(&mut client, json!({"op":"commit","session":"a"}));

    let prices = root.join("src/prices.ax");
    let external = PRICES.replace("{ 1 }", "{ 0 }");
    fs::write(&prices, &external).unwrap();
    rejected(&mut client, json!({"op":"flush"}));
    assert_eq!(fs::read_to_string(&prices).unwrap(), external);
    assert_eq!(
        fs::read_to_string(root.join("src/driver.ax")).unwrap(),
        DRIVER
    );
    assert_eq!(
        ok(&mut client, json!({"op":"head"}))["digest"],
        commit["digest"]
    );
}

#[test]
fn manifest_entry_cannot_escape_the_package_root() {
    let folder = temp::temp_folder();
    let root = folder.join("app");
    fs::create_dir(&root).unwrap();
    fs::write(
        folder.join("outside.ax"),
        "module app\nfn main() -> u64 { 0 }\n",
    )
    .unwrap();
    fs::write(
        root.join("axiom.toml"),
        MANIFEST.replace("src/driver.ax", "../outside.ax"),
    )
    .unwrap();
    rejected(
        &mut Sessions::default(),
        json!({"op":"open_workspace","root":root}),
    );
}

#[cfg(unix)]
#[test]
fn flush_rechecks_the_parent_directory_even_when_source_bytes_match() {
    let folder = temp::temp_folder();
    let root = folder.join("app");
    package(&root);
    let mut client = open(&root);
    ok(&mut client, json!({"op":"begin","session":"a"}));
    ok(&mut client, replace("spare", "{ 8 }"));
    ok(&mut client, json!({"op":"commit","session":"a"}));

    let outside = folder.join("outside");
    fs::rename(root.join("src"), &outside).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("src")).unwrap();
    rejected(&mut client, json!({"op":"flush"}));
    assert_eq!(
        fs::read_to_string(outside.join("driver.ax")).unwrap(),
        DRIVER
    );
}
