#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use axiom::ai::semantic::{CommitError, Transaction, Workspace};
use axiom::patch::PatchOp;
use axiom::sha256::sha256_hex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};

const SOURCE: &str = "module demo
fn left() -> u64 { 10 }
fn right() -> u64 { 20 }
";

fn edit(workspace: &Workspace, name: &str, body: &str) -> Transaction {
    let mut tx = workspace.begin();
    tx.patch(PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: body.into(),
    })
    .unwrap();
    tx
}

#[test]
fn inline_checkpoint_preserves_aba_history_but_has_a_fresh_identity() {
    let original = Workspace::new(SOURCE.into()).unwrap();
    let initial = original.snapshot();
    original.commit(edit(&original, "left", "{ 11 }")).unwrap();
    let head = original
        .commit(edit(&original, "demo::left", "{ 10 }"))
        .unwrap();
    assert_eq!(head.content_digest(), initial.content_digest());

    let foreign = edit(&original, "right", "{ 21 }");
    let bytes = serde_json::to_vec(&original.checkpoint()).unwrap();
    let restored = Workspace::restore(serde_json::from_slice(&bytes).unwrap()).unwrap();
    assert!(matches!(
        restored.commit(foreign),
        Err(CommitError::Foreign)
    ));
    let snapshot = restored.snapshot();
    assert_eq!(snapshot.source(), SOURCE);
    assert_eq!(snapshot.content_digest(), initial.content_digest());
    assert_eq!(snapshot.revision(), 2);
    assert_eq!(snapshot.version("left"), Some(2));
    assert_eq!(snapshot.version("demo::left"), Some(2));
    assert_eq!(snapshot.version("right"), Some(0));
    assert_eq!(
        snapshot.changes_since(1).unwrap(),
        head.changes_since(1).unwrap()
    );

    let next = restored.commit(edit(&restored, "right", "{ 21 }")).unwrap();
    assert_eq!(next.revision(), 3);
    assert_eq!(next.version("right"), Some(3));
    assert_eq!(next.version("left"), Some(2));
    assert_ne!(next.content_digest(), snapshot.content_digest());
    assert_eq!(original.snapshot().source(), SOURCE);
}

#[test]
fn project_checkpoint_preserves_entry_paths_and_canonical_versions() {
    let files = BTreeMap::from([
        (
            "app.ax".into(),
            "module app\nimport deps::fee as f;\nfn total() -> u64 { f::amount() }\n".into(),
        ),
        (
            "deps/fee.ax".into(),
            "module cost\npub fn amount() -> u64 { 1 }\n".into(),
        ),
    ]);
    let original = Workspace::from_files("app.ax".into(), files).unwrap();
    original
        .commit(edit(&original, "cost::amount", "{ 2 }"))
        .unwrap();
    let head = original
        .commit(edit(&original, "total", "{ f::amount() + 1 }"))
        .unwrap();
    let restored = Workspace::restore(original.checkpoint()).unwrap();
    let snapshot = restored.snapshot();
    assert_eq!(snapshot.entry(), "app.ax");
    assert_eq!(snapshot.files(), head.files());
    assert_eq!(snapshot.content_digest(), head.content_digest());
    assert_eq!(snapshot.revision(), 2);
    assert_eq!(snapshot.version("cost::amount"), Some(1));
    assert_eq!(snapshot.version("app::total"), Some(2));
    assert_eq!(
        snapshot.changes_since(0).unwrap(),
        head.changes_since(0).unwrap()
    );

    let next = restored
        .commit(edit(&restored, "cost::amount", "{ 3 }"))
        .unwrap();
    assert_eq!(next.version("cost::amount"), Some(3));
    assert_eq!(next.version("total"), Some(2));
    assert_eq!(
        next.files()["deps/fee.ax"],
        "module cost\npub fn amount() -> u64 { 3 }\n"
    );
    assert_eq!(next.source(), head.source());
}

// Serialize in wire order so invalid inputs reach validation with an intact checksum.
#[derive(Clone, Deserialize, Serialize)]
struct Payload {
    format: u64,
    inline: bool,
    entry: String,
    files: BTreeMap<String, String>,
    revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    test_revision: Option<u64>,
    versions: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    history: Vec<Record>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Record {
    revision: u64,
    parent_digest: String,
    digest: String,
    writes: Vec<HistoryWrite>,
}

#[derive(Clone, Deserialize, Serialize)]
struct HistoryWrite {
    symbol: String,
    path: String,
    action: String,
    symbol_id: Option<String>,
}

impl Payload {
    fn checkpoint(&self) -> Value {
        let checksum = sha256_hex(&serde_json::to_vec(self).unwrap());
        json!({"payload":self,"checksum":checksum})
    }
}

#[test]
fn a_test_only_revision_needs_a_matching_marker_and_an_appended_entry_test() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    let mut payload: Payload =
        serde_json::from_value(workspace.checkpoint()["payload"].clone()).unwrap();
    payload.revision = 1;
    payload.test_revision = Some(1);
    assert!(Workspace::restore(payload.checkpoint()).is_err());
    payload
        .files
        .get_mut("main.ax")
        .unwrap()
        .push_str("test \"valid\" { assert(true); }\n");
    assert!(Workspace::restore(payload.checkpoint()).is_ok());
    for marker in [None, Some(0), Some(2)] {
        payload.test_revision = marker;
        assert!(Workspace::restore(payload.checkpoint()).is_err());
    }
    payload.test_revision = Some(1);
    payload.versions.insert("left".into(), 1);
    assert!(Workspace::restore(payload.checkpoint()).is_err());
}

#[test]
fn restore_checks_integrity_then_validates_metadata_and_recompiles_source() {
    let workspace = Workspace::new(SOURCE.into()).unwrap();
    workspace
        .commit(edit(&workspace, "left", "{ 11 }"))
        .unwrap();
    let checkpoint = workspace.checkpoint();
    let payload: Payload = serde_json::from_value(checkpoint["payload"].clone()).unwrap();
    assert_eq!(payload.checkpoint(), checkpoint);
    assert_eq!(json!(payload.versions), json!({"left":1,"right":0}));

    let mut tampered = checkpoint.clone();
    tampered["payload"]["files"]["main.ax"] = json!(SOURCE);
    for bad in [
        Value::Null,
        json!({}),
        checkpoint["payload"].clone(),
        tampered,
    ] {
        assert!(Workspace::restore(bad.clone()).is_err(), "accepted {bad}");
    }

    let mut bad = payload.clone();
    bad.format += 1;
    assert!(Workspace::restore(bad.checkpoint()).is_err());
    let mut bad = payload.clone();
    bad.entry = "missing.ax".into();
    assert!(Workspace::restore(bad.checkpoint()).is_err());
    for versions in [
        json!({"left":1}),
        json!({"left":1,"right":0,"extra":0}),
        json!({"demo::left":1,"right":0}),
        json!({"left":2,"right":0}),
    ] {
        let mut bad = payload.clone();
        bad.versions = serde_json::from_value(versions.clone()).unwrap();
        assert!(
            Workspace::restore(bad.checkpoint()).is_err(),
            "accepted {versions}"
        );
    }
    let mut broken = payload.clone();
    broken.history[0].digest = "0".repeat(64);
    assert!(Workspace::restore(broken.checkpoint()).is_err());

    // A legacy checkpoint has no history digest to reject the source before compilation.
    let mut payload = payload;
    payload.history.clear();
    let legacy = payload.checkpoint();
    assert_eq!(
        Workspace::restore(legacy.clone()).unwrap().checkpoint(),
        legacy
    );
    for source in [
        "module demo\nfn left(".to_owned(),
        SOURCE.replace("{ 10 }", "ensures |r| { r == 0 } { 10 }"),
    ] {
        let mut bad = payload.clone();
        bad.files.insert("main.ax".into(), source.clone());
        assert!(
            Workspace::restore(bad.checkpoint()).is_err(),
            "accepted {source}"
        );
    }
}

fn sessions(requests: &[Value], errors: &[(usize, &str)]) -> Vec<Value> {
    let cwd = temp::temp_folder();
    let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .arg("sessions")
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for request in requests {
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(std::fs::read_dir(&cwd).unwrap().next().is_none());
    let replies: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), requests.len());
    for (i, reply) in replies.iter().enumerate() {
        if let Some(&(_, code)) = errors.iter().find(|&&(index, _)| index == i) {
            assert_eq!(reply["ok"], false, "{} returned {reply}", requests[i]);
            assert_eq!(reply["error"]["code"], code, "{reply}");
        } else {
            assert_eq!(reply["ok"], true, "{} returned {reply}", requests[i]);
        }
    }
    replies
}

#[test]
fn sessions_transfer_only_the_committed_head_and_allow_retry_after_failed_restore() {
    let initial = Workspace::new(SOURCE.into()).unwrap().checkpoint();
    let first = sessions(
        &[
            json!({"op":"checkpoint"}),
            json!({"op":"open","source":SOURCE}),
            json!({"op":"begin","session":"stale"}),
            json!({"op":"patch","session":"stale","kind":"replace_body","fn_name":"left","code":"{ 99 }"}),
            json!({"op":"begin","session":"winner"}),
            json!({"op":"patch","session":"winner","kind":"replace_body","fn_name":"left","code":"{ 11 }"}),
            json!({"op":"commit","session":"winner"}),
            json!({"op":"restore","checkpoint":initial}),
            json!({"op":"checkpoint"}),
            json!({"op":"read","session":"stale"}),
        ],
        &[(0, "not_open"), (7, "already_open")],
    );
    assert_eq!(first[9]["source"], SOURCE.replace("10", "99"));
    let checkpoint = &first[8]["checkpoint"];
    let committed = SOURCE.replace("10", "11");
    assert_eq!(checkpoint["payload"]["files"]["main.ax"], committed);
    let mut corrupt = checkpoint.clone();
    corrupt["checksum"] = json!("0".repeat(64));

    let second = sessions(
        &[
            json!({"op":"restore","checkpoint":corrupt}),
            json!({"op":"restore","checkpoint":checkpoint}),
            json!({"op":"read","session":"stale"}),
            json!({"op":"restore","checkpoint":initial}),
            json!({"op":"head","name":"left"}),
            json!({"op":"checkpoint"}),
            json!({"op":"begin","session":"stale"}),
            json!({"op":"patch","session":"stale","kind":"replace_body","fn_name":"right","code":"{ 21 }"}),
            json!({"op":"commit","session":"stale","expected_head":1}),
        ],
        &[
            (0, "invalid_checkpoint"),
            (2, "unknown_session"),
            (3, "already_open"),
        ],
    );
    assert_eq!(
        second[1],
        json!({"ok":true,"revision":1,"digest":first[6]["digest"]})
    );
    assert_eq!(second[4]["source"], committed);
    assert_eq!(second[4]["version"], 1);
    assert_eq!(second[5], first[8]);
    assert_eq!(second[6]["base_revision"], 1);
    assert_eq!(second[8]["revision"], 2);
}
