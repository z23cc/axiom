use axiom::ai::semantic::protocol::Sessions;
use serde_json::{Value, json};

fn ok(cli: &mut Sessions, request: Value) -> Value {
    let reply = cli.handle(&request);
    assert_eq!(reply["ok"], true, "{request} returned {reply}");
    reply
}

fn patch(session: &str, name: &str, body: &str) -> Value {
    json!({"op":"patch","session":session,"kind":"replace_body","fn_name":name,"code":body})
}

#[test]
fn batch_preserves_comments_and_later_spans_across_files() {
    let main = "module app
import prices as p;
fn local() -> u64 { 1 }
fn total() -> u64 { p::fee() + p::extra() + local() }
";
    let prices = "module rates
pub fn fee() -> u64 { 2 } // keep this }
 // { between functions
pub fn extra() -> u64 { 3 }
";
    let mut cli = Sessions::default();
    ok(
        &mut cli,
        json!({"op":"open","entry":"main.ax","files":{
            "main.ax":main,"prices.ax":prices
        }}),
    );
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    let fee = "{\n    // updated fee\n    200\n}";
    ok(
        &mut cli,
        json!({"op":"batch","session":"a","edits":[
            {"fn_name":"rates::fee","code":fee},
            {"fn_name":"local","code":"{ 10 }"},
            {"fn_name":"rates::extra","code":"{ 30 }"}
        ]}),
    );
    let mut expected = json!({
        "main.ax":main.replace("{ 1 }", "{ 10 }"),
        "prices.ax":prices.replace("{ 2 }", fee).replace("{ 3 }", "{ 30 }")
    });
    let draft = ok(&mut cli, json!({"op":"read","session":"a"}));
    assert_eq!(draft["files"], expected);
    ok(&mut cli, patch("a", "rates::extra", "{ 4 }"));
    expected["prices.ax"] = json!(prices.replace("{ 2 }", fee).replace("{ 3 }", "{ 4 }"));
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    assert_eq!(ok(&mut cli, json!({"op":"head"}))["files"], expected);
}

#[test]
fn failed_edits_preserve_draft_and_same_target_replays_on_shifted_head() {
    let source = "module app
fn first() -> u64 { 1 }
// keep this comment
fn later() -> u64 { 2 }
";
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":source}));
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    ok(&mut cli, patch("a", "later", "{ 2222 }"));
    let read = json!({"op":"read","session":"a"});
    let draft = ok(&mut cli, read.clone());
    assert_eq!(draft["source"], source.replace("{ 2 }", "{ 2222 }"));
    for request in [
        patch("a", "later", "{ 3"),
        json!({"op":"batch","session":"a","edits":[
            {"fn_name":"first","code":"{ 9 }"},
            {"fn_name":"later","code":"{ true }"}
        ]}),
    ] {
        let reply = cli.handle(&request);
        assert_eq!(reply["error"]["code"], "rejected", "{reply}");
        assert_eq!(ok(&mut cli, read.clone()), draft);
    }
    ok(&mut cli, patch("a", "later", "{ 4 }"));
    ok(&mut cli, json!({"op":"begin","session":"b"}));
    ok(&mut cli, patch("b", "first", "{ 11111 }"));
    ok(&mut cli, json!({"op":"commit","session":"b"}));
    let expected = source
        .replace("{ 1 }", "{ 11111 }")
        .replace("{ 2 }", "{ 4 }");
    let preview = ok(&mut cli, json!({"op":"preview","session":"a"}));
    assert_eq!(preview["source"], expected);
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    assert_eq!(ok(&mut cli, json!({"op":"head"}))["source"], expected);
}

#[test]
fn successive_edits_preserve_crlf_and_trailing_comments_around_string_braces() {
    let source = concat!(
        "module app\r\n",
        "fn label() -> str { \"} {\" } // keep }\r\n",
        "fn next() -> u64 { 1 } // keep {\r\n",
    );
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":source}));
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    ok(&mut cli, patch("a", "label", "{\n    \"{{ }\"\n}"));
    let expanded = source.replace("{ \"} {\" }", "{\r\n    \"{{ }\"\r\n}");
    let draft = ok(&mut cli, json!({"op":"read","session":"a"}));
    assert_eq!(draft["source"], expanded);
    ok(&mut cli, patch("a", "next", "{ 22 }"));
    ok(&mut cli, patch("a", "label", r#"{ "}" }"#));
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    let expected = source.replace("} {", "}").replace("{ 1 }", "{ 22 }");
    assert_eq!(ok(&mut cli, json!({"op":"head"}))["source"], expected);
}

#[test]
fn batch_rejects_moving_a_comment_to_another_target() {
    let source = "module app
fn first() -> u64 { /* local */ 1 }
fn second() -> u64 { 2 }
";
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":source}));
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    let batch = |first: &str, second: &str| {
        json!({"op":"batch","session":"a","edits":[
            {"fn_name":"first","code":first},
            {"fn_name":"second","code":second}
        ]})
    };
    let reply = cli.handle(&batch("{ 3 }", "{ /* local */ 4 }"));
    assert_eq!(reply["error"]["code"], "rejected", "{reply}");
    let draft = ok(&mut cli, json!({"op":"read","session":"a"}));
    assert_eq!(draft["source"], source);
    ok(&mut cli, batch("{ /* local */ 3 }", "{ 4 }"));
}

#[test]
fn tuple_batch_preserves_untouched_helper_and_rejects_an_extra_function() {
    let source = "module app
fn first() -> u64 { let (x, y) = (1, 2); x }
fn helper() -> u64 { let (x, y) = (3, 4); y }
fn last() -> u64 { let (x, y) = (5, 6); x }
";
    let mut cli = Sessions::default();
    ok(&mut cli, json!({"op":"open","source":source}));
    ok(&mut cli, json!({"op":"begin","session":"a"}));
    let batch = |last: &str| {
        json!({"op":"batch","session":"a","edits":[
            {"fn_name":"first","code":"{ let (x, y) = (100, 200); y }"},
            {"fn_name":"last","code":last}
        ]})
    };
    let last = "{ let (x, y) = (7, 8); y }";
    let reply = cli.handle(&batch(&format!("{last}\nfn extra() -> u64 {{ 9 }}")));
    assert_eq!(reply["error"]["code"], "rejected", "{reply}");
    let draft = ok(&mut cli, json!({"op":"read","session":"a"}));
    assert_eq!(draft["source"], source);
    ok(&mut cli, batch(last));
    let expected = source
        .replace("(1, 2); x", "(100, 200); y")
        .replace("(5, 6); x", "(7, 8); y");
    ok(&mut cli, json!({"op":"commit","session":"a"}));
    assert_eq!(ok(&mut cli, json!({"op":"head"}))["source"], expected);
}
