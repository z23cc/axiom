#[cfg(unix)]
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use axiom::ai::semantic::protocol::{SessionHub, Sessions};
use serde_json::{json, Value};
use std::{sync::Barrier, thread};

const SOURCE: &str = "module demo\nfn value() -> u64 { 0 }\n";

fn ok(client: &mut Sessions, request: Value) -> Value {
    let response = client.handle(&request);
    assert_eq!(response["ok"], true, "{request} returned {response}");
    response
}

fn error(client: &mut Sessions, request: Value, code: &str) {
    let response = client.handle(&request);
    assert_eq!(response["ok"], false, "{request} returned {response}");
    assert_eq!(
        response["error"]["code"], code,
        "{request} returned {response}"
    );
}

fn open(client: &mut Sessions) {
    ok(client, json!({"op":"open", "source":SOURCE}));
}

fn draft(client: &mut Sessions, session: &str, code: &str) -> Value {
    ok(client, json!({"op":"begin", "session":session}));
    ok(
        client,
        json!({"op":"patch", "session":session, "kind":"replace_body",
                      "fn_name":"value", "code":code}),
    );
    ok(client, json!({"op":"preview", "session":session}))
}

fn commit(session: &str, id: &str, preview: &Value) -> Value {
    json!({"op":"commit", "session":session, "commit_id":id,
           "expected_head":preview["head_revision"], "expected_digest":preview["digest"]})
}

fn receipt(id: &str) -> Value {
    json!({"op":"receipt", "commit_id":id})
}

fn assert_publication(reply: &Value, preview: &Value) {
    assert_eq!(reply["revision"], preview["revision"], "{reply}");
    assert_eq!(reply["digest"], preview["digest"], "{reply}");
}

#[test]
fn retries_return_the_original_publication_without_consuming_a_new_draft() {
    let mut client = Sessions::default();
    open(&mut client);
    let first = draft(&mut client, "a", "{ 1 }");
    let request = commit("a", "job.1_A-b", &first);
    error(&mut client, receipt("job.1_A-b"), "unknown_commit");
    let published = ok(&mut client, request.clone());
    assert_publication(&published, &first);
    assert_ne!(published["replayed"], true);
    error(
        &mut client,
        json!({"op":"read", "session":"a"}),
        "unknown_session",
    );
    let retry = ok(&mut client, request);
    assert_eq!(retry["replayed"], true);
    assert_publication(&retry, &first);

    let second = draft(&mut client, "b", "{ 2 }");
    let retry = ok(&mut client, commit("b", "job.1_A-b", &first));
    assert_eq!(retry["replayed"], true);
    assert_publication(&retry, &first);
    let ordinary = ok(&mut client, json!({"op":"commit", "session":"b"}));
    assert_eq!(ordinary["revision"], 2);
    assert_publication(&ordinary, &second);
    assert_publication(&ok(&mut client, receipt("job.1_A-b")), &first);
    assert_publication(&ok(&mut client, json!({"op":"head"})), &second);
}

#[test]
fn either_guard_changing_conflicts_even_without_an_active_session() {
    let mut client = Sessions::default();
    open(&mut client);
    let first = draft(&mut client, "a", "{ 1 }");
    let request = commit("a", "k", &first);
    ok(&mut client, request.clone());
    for (field, value) in [
        ("expected_head", json!(1)),
        ("expected_digest", json!("0".repeat(64))),
    ] {
        let mut changed = request.clone();
        changed[field] = value;
        error(&mut client, changed, "idempotency_conflict");
    }
    assert_publication(&ok(&mut client, receipt("k")), &first);
    assert_publication(&ok(&mut client, json!({"op":"head"})), &first);
}

#[test]
fn invalid_ids_and_incomplete_guards_preserve_the_draft() {
    let mut client = Sessions::default();
    open(&mut client);
    let preview = draft(&mut client, "a", "{ 1 }");
    let id = "z".repeat(128);
    let request = commit("a", &id, &preview);
    for invalid in [
        Value::Null,
        json!(42),
        json!(""),
        json!("a b"),
        json!("a/b"),
        json!("é"),
        json!("z".repeat(129)),
    ] {
        let mut bad = request.clone();
        bad["commit_id"] = invalid.clone();
        error(&mut client, bad, "invalid_request");
        error(
            &mut client,
            json!({"op":"receipt", "commit_id":invalid}),
            "invalid_request",
        );
    }
    error(&mut client, json!({"op":"receipt"}), "invalid_request");
    for field in ["expected_head", "expected_digest"] {
        let mut bad = request.clone();
        bad.as_object_mut().unwrap().remove(field);
        error(&mut client, bad, "invalid_request");
    }
    error(&mut client, receipt(&id), "unknown_commit");
    assert_publication(&ok(&mut client, request), &preview);
    assert_publication(&ok(&mut client, receipt(&id)), &preview);
}

#[test]
fn failed_guards_do_not_reserve_an_id_or_publish_a_receipt() {
    let mut client = Sessions::default();
    open(&mut client);
    let initial = ok(&mut client, json!({"op":"head"}));
    let preview = draft(&mut client, "a", "{ 1 }");
    let mut wrong = commit("a", "retry", &preview);
    wrong["expected_digest"] = initial["digest"].clone();
    error(&mut client, wrong, "digest_mismatch");
    error(&mut client, receipt("retry"), "unknown_commit");

    let other = draft(&mut client, "b", "{ 2 }");
    let mut stale = commit("b", "retry", &other);
    stale["expected_head"] = json!(1);
    error(&mut client, stale, "stale_head");
    error(&mut client, receipt("retry"), "unknown_commit");
    assert_eq!(ok(&mut client, json!({"op":"head"})), initial);

    let valid = draft(&mut client, "c", "{ 3 }");
    assert_publication(&ok(&mut client, commit("c", "retry", &valid)), &valid);
    assert_publication(&ok(&mut client, receipt("retry")), &valid);
}

#[test]
fn racing_clients_publish_once_and_only_the_winner_loses_its_draft() {
    let hub = SessionHub::default();
    let mut a = hub.connect();
    let mut b = hub.connect();
    open(&mut a);
    let first = draft(&mut a, "a", "{ 1 }");
    let second = draft(&mut b, "b", "{ 1 }");
    assert_publication(&second, &first);
    let start = Barrier::new(2);
    let (ra, rb) = thread::scope(|scope| {
        let worker = scope.spawn(|| {
            start.wait();
            ok(&mut a, commit("a", "shared", &first))
        });
        start.wait();
        let rb = ok(&mut b, commit("b", "shared", &second));
        (worker.join().unwrap(), rb)
    });
    assert_ne!(ra["replayed"] == true, rb["replayed"] == true);
    for (client, name, reply) in [(&mut a, "a", ra), (&mut b, "b", rb)] {
        assert_publication(&reply, &first);
        let read = json!({"op":"read", "session":name});
        if reply["replayed"] == true {
            assert_eq!(ok(client, read)["source"], first["source"]);
        } else {
            error(client, read, "unknown_session");
        }
        assert_publication(&ok(client, receipt("shared")), &first);
        assert_eq!(ok(client, json!({"op":"head"}))["revision"], 1);
    }
}

#[cfg(unix)]
fn state_dir() -> temp::TempPath {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp::temp_folder();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

#[cfg(unix)]
#[test]
fn receipt_survives_restart_and_later_ordinary_publication() {
    let dir = state_dir();
    let restart = || SessionHub::persistent(&dir).unwrap().connect();
    let mut client = restart();
    open(&mut client);
    let first = draft(&mut client, "a", "{ 1 }");
    let request = commit("a", "saved", &first);
    assert_publication(&ok(&mut client, request.clone()), &first);
    drop(client);

    let mut client = restart();
    assert_publication(&ok(&mut client, receipt("saved")), &first);
    let second = draft(&mut client, "a", "{ 2 }");
    let retry = ok(&mut client, request.clone());
    assert_eq!(retry["replayed"], true);
    assert_publication(&retry, &first);
    assert_publication(
        &ok(&mut client, json!({"op":"commit", "session":"a"})),
        &second,
    );
    drop(client);

    let mut client = restart();
    assert_publication(&ok(&mut client, receipt("saved")), &first);
    assert_publication(&ok(&mut client, json!({"op":"head"})), &second);
    let third = draft(&mut client, "c", "{ 3 }");
    assert_publication(&ok(&mut client, commit("c", "later", &third)), &third);
    drop(client);

    let mut client = restart();
    assert_publication(&ok(&mut client, receipt("later")), &third);
    assert_publication(&ok(&mut client, receipt("saved")), &first);
    let retry = ok(&mut client, request);
    assert_eq!(retry["replayed"], true);
    assert_publication(&retry, &first);
    assert_publication(&ok(&mut client, json!({"op":"head"})), &third);
}

#[cfg(unix)]
#[test]
fn failed_checkpoint_write_leaves_no_receipt_in_memory_or_on_disk() {
    use std::fs;
    let dir = state_dir();
    let mut client = SessionHub::persistent(&dir).unwrap().connect();
    open(&mut client);
    let preview = draft(&mut client, "a", "{ 1 }");
    let path = dir.join("checkpoint.json");
    let saved = dir.join("saved");
    fs::rename(&path, &saved).unwrap();
    fs::create_dir(&path).unwrap();
    error(
        &mut client,
        commit("a", "failed", &preview),
        "storage_error",
    );
    error(&mut client, receipt("failed"), "unknown_commit");
    assert_eq!(ok(&mut client, json!({"op":"head"}))["revision"], 0);
    drop(client);

    fs::remove_dir(&path).unwrap();
    fs::rename(saved, path).unwrap();
    let mut client = SessionHub::persistent(&dir).unwrap().connect();
    error(&mut client, receipt("failed"), "unknown_commit");
    assert_eq!(ok(&mut client, json!({"op":"head"}))["revision"], 0);
}
