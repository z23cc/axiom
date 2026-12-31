use axiom::ai::semantic::{CommitError, Transaction, Workspace};
use axiom::patch::PatchOp;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};

const OBSERVED: [&str; 3] = ["alpha::amount", "total", "zeta::subtotal"];

fn files() -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            "main.ax".into(),
            "module app
import prices as p;
import backup as b;
fn total() -> u64 { p::subtotal() + p::subtotal() }
fn spare() -> u64 { b::amount() }
"
            .into(),
        ),
        (
            "prices.ax".into(),
            "module zeta
import deps::fees as f;
pub fn subtotal() -> u64 { f::amount() }
"
            .into(),
        ),
        (
            "deps/fees.ax".into(),
            "module alpha\npub fn amount() -> u64 { 10 }\n".into(),
        ),
        (
            "backup.ax".into(),
            "module beta\npub fn amount() -> u64 { 20 }\n".into(),
        ),
    ])
}

fn workspace() -> Workspace {
    Workspace::from_files("main.ax".into(), files()).unwrap()
}

fn edit(workspace: &Workspace, name: &str, code: &str) -> Transaction {
    let mut tx = workspace.begin();
    tx.patch(PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: code.into(),
    })
    .unwrap();
    tx
}

#[test]
fn aliased_calls_return_sorted_unique_keys_and_leave_unrelated_symbols_unpinned() {
    let workspace = workspace();
    let mut reader = edit(&workspace, "spare", "{ 7 }");
    assert_eq!(reader.observe_transitive("app::total").unwrap(), OBSERVED);
    assert_eq!(reader.observe_transitive("total").unwrap(), OBSERVED);
    // The same local name in another module is outside total's call graph.
    workspace
        .commit(edit(&workspace, "beta::amount", "{ 21 }"))
        .unwrap();
    let merged = workspace.commit(reader).unwrap();
    assert_eq!(merged.revision(), 2);
    assert_eq!(merged.version("beta::amount"), Some(1));
    assert_eq!(merged.version("spare"), Some(2));
}

#[test]
fn text_and_shadowed_calls_do_not_pin_the_global_function() {
    let ws = Workspace::new(
        r#"module main
        fn fee(n: u64) -> u64 { n + 1 }
        fn main() -> u64 { let fee = fee(1); fee }
        fn label() -> str { "fee(1)" }
        fn example() -> u64 {
            // fee(1)
            0
        }
        fn local() -> u64 { let fee = |n| n + 2; fee(1) }
        fn apply(fee: fn(u64) -> u64) -> u64 { fee(1) }
        fn spare() -> u64 { 0 }"#
            .into(),
    )
    .unwrap();
    let mut unrelated = edit(&ws, "spare", "{ 7 }");
    for name in ["label", "example", "local", "apply"] {
        assert_eq!(unrelated.observe_transitive(name).unwrap(), [name]);
    }

    // The initializer still resolves to the global function before the local binds.
    let mut caller = edit(&ws, "spare", "{ 8 }");
    assert_eq!(caller.observe_transitive("main").unwrap(), ["fee", "main"]);
    ws.commit(edit(&ws, "fee", "{ n + 3 }")).unwrap();
    assert_eq!(
        ws.commit(caller).unwrap_err(),
        CommitError::Conflict {
            symbol: "fee".into()
        }
    );
    assert_eq!(ws.commit(unrelated).unwrap().revision(), 2);
}

#[test]
fn implicit_drop_pins_its_helper_only_for_the_resolved_guard_type() {
    let files = BTreeMap::from([
        (
            "main.ax".into(),
            "module app
            import backup as b;
            struct Guard { id: u64 }
            fn fee() -> u64 { 1 }
            impl Drop for Guard { fn drop(self) { let _v = fee(); } }
            fn use_it() -> u64 { let g = new Guard { id: 7 }; g.id }
            fn spare() -> u64 { b::unrelated() }"
                .into(),
        ),
        (
            "backup.ax".into(),
            "module other
            struct Guard { id: u64 }
            pub fn unrelated() -> u64 { let g = new Guard { id: 8 }; g.id }"
                .into(),
        ),
    ]);
    let ws = Workspace::from_files("main.ax".into(), files).unwrap();
    let mut reader = edit(&ws, "spare", "{ 9 }");
    assert_eq!(
        reader.observe_transitive("use_it").unwrap(),
        ["fee", "use_it"]
    );
    let mut unrelated = edit(&ws, "spare", "{ 10 }");
    assert_eq!(
        unrelated.observe_transitive("other::unrelated").unwrap(),
        ["other::unrelated"]
    );

    let writer = edit(&ws, "fee", "{ 2 }");
    for report in [writer.dependents("fee").unwrap(), writer.impact().unwrap()] {
        assert_eq!(report["direct_callers"], json!([]));
        assert_eq!(report["transitive_callers"], json!(["use_it"]));
    }
    ws.commit(writer).unwrap();
    assert_eq!(
        ws.commit(reader).unwrap_err(),
        CommitError::Conflict {
            symbol: "fee".into()
        }
    );
    assert_eq!(ws.commit(unrelated).unwrap().revision(), 2);
}

#[test]
fn a_helper_aba_conflicts_with_transitive_but_not_exact_observation() {
    let workspace = workspace();
    let mut transitive = workspace.begin();
    transitive.observe_transitive("total").unwrap();
    let mut exact = workspace.begin();
    exact.observe("total").unwrap();
    for tx in [&mut transitive, &mut exact] {
        tx.patch(PatchOp::ReplaceBody {
            fn_name: "spare".into(),
            body_src: "{ 7 }".into(),
        })
        .unwrap();
    }
    for code in ["{ 11 }", "{ 10 }"] {
        workspace
            .commit(edit(&workspace, "alpha::amount", code))
            .unwrap();
    }
    assert_eq!(workspace.snapshot().files(), &files());
    let conflict = CommitError::Conflict {
        symbol: "alpha::amount".into(),
    };
    assert_eq!(workspace.preview(&transitive).unwrap_err(), conflict);
    assert_eq!(workspace.rebase(&mut transitive).unwrap_err(), conflict);
    assert_eq!(workspace.commit(transitive).unwrap_err(), conflict);
    let merged = workspace.commit(exact).unwrap();
    assert_eq!(merged.revision(), 3);
    assert_eq!(merged.version("alpha::amount"), Some(2));
    assert_eq!(merged.version("total"), Some(0));
}

#[test]
fn observation_follows_the_draft_replacement_instead_of_the_base_calls() {
    for changed in ["alpha::amount", "beta::amount"] {
        let workspace = workspace();
        let mut draft = edit(&workspace, "total", "{ b::amount() }");
        assert_eq!(
            draft.observe_transitive("total").unwrap(),
            ["beta::amount", "total"]
        );
        workspace
            .commit(edit(&workspace, changed, "{ 42 }"))
            .unwrap();

        if changed == "beta::amount" {
            assert_eq!(
                workspace.commit(draft).unwrap_err(),
                CommitError::Conflict {
                    symbol: changed.into()
                }
            );
        } else {
            let merged = workspace.commit(draft).unwrap();
            assert_eq!(merged.version("alpha::amount"), Some(1));
            assert_eq!(merged.version("total"), Some(2));
        }
    }
}

#[test]
fn the_root_is_pinned_even_when_its_callees_do_not_change() {
    let workspace = workspace();
    let mut transitive = edit(&workspace, "spare", "{ 7 }");
    transitive.observe_transitive("app::total").unwrap();
    let mut exact = edit(&workspace, "spare", "{ 7 }");
    exact.observe("app::total").unwrap();
    workspace
        .commit(edit(&workspace, "total", "{ 5 }"))
        .unwrap();
    for reader in [transitive, exact] {
        assert_eq!(
            workspace.commit(reader).unwrap_err(),
            CommitError::Conflict {
                symbol: "total".into()
            }
        );
    }
}

#[test]
fn sessions_report_the_canonical_read_set_and_enforce_it_on_commit() {
    let requests = [
        json!({"op":"open","entry":"main.ax","files":files()}),
        json!({"op":"begin","session":"reader"}),
        json!({"op":"observe_transitive","session":"reader","name":"app::total"}),
        json!({"op":"patch","session":"reader","kind":"replace_body","fn_name":"spare","code":"{ 7 }"}),
        json!({"op":"begin","session":"writer"}),
        json!({"op":"patch","session":"writer","kind":"replace_body","fn_name":"zeta::subtotal","code":"{ 8 }"}),
        json!({"op":"commit","session":"writer"}),
        json!({"op":"commit","session":"reader"}),
        json!({"op":"head","name":"spare"}),
    ];
    let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .arg("sessions")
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
    for (i, reply) in replies.iter().enumerate() {
        assert_eq!(reply["ok"], i != 7, "{} returned {reply}", requests[i]);
    }
    assert_eq!(replies[2]["observed"], json!(OBSERVED));
    assert_eq!(replies[7]["error"]["code"], "conflict");
    assert_eq!(replies[7]["error"]["symbol"], "zeta::subtotal");
    assert_eq!(replies[8]["revision"], 1);
    assert_eq!(replies[8]["version"], 0);
}

#[test]
fn reading_a_single_declaration_pins_the_draft_but_listing_does_not() {
    let mut client = axiom::ai::semantic::protocol::Sessions::default();
    let mut request = |q: Value| {
        let response = client.handle(&q);
        assert_eq!(response["ok"], true, "{q}: {response}");
        response
    };
    request(json!({"op":"open","entry":"main.ax","files":files()}));
    for session in ["reader", "lister", "writer"] {
        request(json!({"op":"begin","session":session}));
    }
    let list = request(json!({"op":"symbols","session":"lister"}));
    assert!(
        list["symbols"]
            .as_array()
            .unwrap()
            .contains(&json!("zeta::subtotal"))
    );
    let read = request(json!({"op":"symbol","session":"reader","name":"zeta::subtotal"}));
    assert_eq!(read["code"], "pub fn subtotal() -> u64 { f::amount() }");
    assert_eq!(read["version"], 0);
    assert_eq!(read["path"], "prices.ax");
    assert!(read.get("files").is_none());
    for (session, name) in [
        ("reader", "total"),
        ("lister", "spare"),
        ("writer", "zeta::subtotal"),
    ] {
        request(
            json!({"op":"patch","session":session,"kind":"replace_body","fn_name":name,"code":"{ 8 }"}),
        );
    }
    request(json!({"op":"commit","session":"writer"}));
    request(json!({"op":"commit","session":"lister"}));
    let conflict = client.handle(&json!({"op":"commit","session":"reader"}));
    assert_eq!(conflict["error"]["symbol"], "zeta::subtotal");
}
