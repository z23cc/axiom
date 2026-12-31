use axiom::ai::semantic::protocol::Sessions;
use serde_json::{json, Value};

fn ok(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn replace(session: &str, name: &str, code: &str) -> Value {
    json!({"op":"patch","session":session,"kind":"replace_body","fn_name":name,"code":code})
}

#[test]
fn nested_let_scopes_survive_retry_and_rebase_and_track_branch_dependencies() {
    let source = "module app
fn fee(x: u64) -> u64 { x + 1 }
fn total(x: u64) -> u64 { x }
fn quote(x: u64) -> u64 { total(x) }
";
    let body = "{
    let base: u64 = x + 2;
    if base > 5 {
        let extra = base * 2;
        if extra > 20 { fee(extra) } else { extra }
    } else { base }
}";
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":source}));
    for session in ["a", "b"] {
        ok(&mut cli, json!({"op":"begin","session":session}));
    }
    ok(&mut cli, replace("a", "total", "{ let y = x + 3; y }"));
    let read = json!({"op":"read","session":"a"});
    let draft = ok(&mut cli, read.clone());
    for invalid in [
        body.replace("else { extra }", "else { false }"),
        body.replace("else { base }", "else { extra }"),
    ] {
        let reply = cli.handle(&replace("a", "total", &invalid));
        assert_eq!(reply["error"]["code"], "rejected", "{invalid}: {reply}");
        assert_eq!(ok(&mut cli, read.clone()), draft);
    }

    ok(&mut cli, replace("b", "fee", "{ x + 4 }"));
    ok(&mut cli, json!({"op":"commit","session":"b"}));
    ok(&mut cli, replace("a", "total", body));
    let merged = ok(&mut cli, json!({"op":"rebase","session":"a"}));
    assert_eq!(merged["base_revision"], 1);
    assert_eq!(
        merged["source"],
        source.replace("x + 1", "x + 4").replace("{ x }", body)
    );
    ok(&mut cli, json!({"op":"commit","session":"a"}));

    ok(&mut cli, json!({"op":"begin","session":"c"}));
    let patch = ok(&mut cli, replace("c", "fee", "{ x + 7 }"));
    assert_eq!(patch["cache_hits"], 0);
    let impact = ok(&mut cli, json!({"op":"impact","session":"c"}));
    assert_eq!(impact["direct_callers"], json!(["total"]));
    assert_eq!(impact["transitive_callers"], json!(["quote", "total"]));
    for name in ["total", "quote"] {
        assert_eq!(impact["proofs"][name]["inputs_changed"], true, "{name}");
    }
}
