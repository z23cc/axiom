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
    assert!(draft
        .patch(replace("receipt", "{ p::discount() == 5 }"))
        .is_err());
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
