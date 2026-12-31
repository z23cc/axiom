use axiom::ai::semantic::{Transaction, Workspace};
use axiom::patch::PatchOp;
use serde_json::json;

fn workspace() -> Workspace {
    let main = "module app
import prices as p;
fn total() -> u64 { p::regular() }
fn receipt() -> u64 { total() }
";
    let prices = "module rates
pub fn regular() -> u64 { 10 }
pub fn discount() -> u64 { 5 }
pub fn fee() -> u64 { regular() }
";
    Workspace::from_files(
        "main.ax".into(),
        [
            ("main.ax".into(), main.into()),
            ("prices.ax".into(), prices.into()),
        ]
        .into(),
    )
    .unwrap()
}

fn replace(name: &str, body: &str) -> PatchOp {
    PatchOp::ReplaceBody {
        fn_name: name.into(),
        body_src: body.into(),
    }
}

#[test]
fn draft_edges_are_private_and_survive_a_rejected_patch() {
    let ws = workspace();
    let mut sibling = ws.begin();
    let mut draft = ws.begin();
    draft.patch(replace("total", "{ p::fee() }")).unwrap();
    let callers = draft.dependents("rates::fee").unwrap();
    assert_eq!(callers["direct_callers"], json!(["total"]));
    assert_eq!(callers["transitive_callers"], json!(["receipt", "total"]));
    let impact = draft.impact().unwrap();
    assert_eq!(impact["direct_callers"], json!(["receipt"]));

    // This would disconnect receipt from total, but its result has the wrong type.
    assert!(
        draft
            .patch(replace("receipt", "{ p::discount() == 5 }"))
            .is_err()
    );
    assert_eq!(draft.impact().unwrap(), impact);
    assert_eq!(draft.dependents("rates::fee").unwrap(), callers);
    assert_eq!(
        draft.observe_transitive("receipt").unwrap(),
        ["rates::fee", "rates::regular", "receipt", "total"]
    );

    ws.commit(draft).unwrap();
    assert_eq!(
        sibling.dependents("rates::fee").unwrap()["direct_callers"],
        json!([])
    );
    assert_eq!(
        sibling.observe_transitive("receipt").unwrap(),
        ["rates::regular", "receipt", "total"]
    );
}

fn assert_merged_graph(tx: &mut Transaction) {
    assert_eq!(
        tx.observe_transitive("receipt").unwrap(),
        ["rates::discount", "rates::fee", "receipt", "total"]
    );
    assert_eq!(
        tx.dependents("rates::discount").unwrap()["transitive_callers"],
        json!(["rates::fee", "receipt", "total"])
    );
    assert_eq!(
        tx.dependents("rates::regular").unwrap()["direct_callers"],
        json!([])
    );
}

#[test]
fn rebase_and_restore_link_the_local_call_to_the_updated_import() {
    let ws = workspace();
    let mut local = ws.begin();
    local.patch(replace("total", "{ p::fee() }")).unwrap();
    let mut remote = ws.begin();
    remote
        .patch(replace("rates::fee", "{ discount() }"))
        .unwrap();
    ws.commit(remote).unwrap();

    assert_eq!(
        local.dependents("rates::discount").unwrap()["direct_callers"],
        json!([])
    );
    ws.rebase(&mut local).unwrap();
    assert_eq!(local.base_revision(), 1);
    assert_merged_graph(&mut local);
    assert_eq!(
        ws.begin().dependents("rates::discount").unwrap()["transitive_callers"],
        json!(["rates::fee"])
    );

    ws.commit(local).unwrap();
    assert_merged_graph(&mut ws.begin());
    let restored = Workspace::restore(ws.checkpoint()).unwrap();
    assert_merged_graph(&mut restored.begin());
}

#[test]
fn rename_after_stale_commit_uses_both_imports_current_callers() {
    let main = "module app
import quotes as q;
fn total() -> u64 { q::quote() }
";
    let quotes = "module orders
import prices as p;
pub fn quote() -> u64 { p::subtotal() }
";
    let prices = "module rates
pub fn fee() -> u64 { 1 }
pub fn subtotal() -> u64 { 10 }
";
    let ws = Workspace::from_files(
        "main.ax".into(),
        [
            ("main.ax".into(), main.into()),
            ("quotes.ax".into(), quotes.into()),
            ("prices.ax".into(), prices.into()),
        ]
        .into(),
    )
    .unwrap();
    let mut first = ws.begin();
    let mut stale = ws.begin();
    first
        .patch(replace("rates::subtotal", "{ 10 + fee() }"))
        .unwrap();
    stale
        .patch(replace("orders::quote", "{ p::subtotal() + p::fee() }"))
        .unwrap();
    for (tx, caller) in [(&first, "rates::subtotal"), (&stale, "orders::quote")] {
        assert_eq!(
            tx.dependents("rates::fee").unwrap()["direct_callers"],
            json!([caller])
        );
    }

    ws.commit(first).unwrap();
    ws.commit(stale).unwrap();
    let plan = ws.begin().plan_rename("rates::fee", "charge").unwrap();
    assert_eq!(plan["base_revision"], 2);
    assert_eq!(
        plan["callers"],
        json!([
            {"fn_name":"orders::quote","code":"{ p::subtotal() + p::charge() }"},
            {"fn_name":"rates::subtotal","code":"{ 10 + charge() }"}
        ])
    );
}
