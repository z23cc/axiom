use axiom::lsp::{handle_lsp_message, LspState};
use serde_json::{json, Value};

#[test]
fn marker_like_identifier_preserves_shadowed_local_bindings() {
    let uri = "file:///marker.ax";
    let line = "fn main() -> u64 { let x=1;let x=2;let z__axiom_use_0_=4;x }";
    let text = format!("module marker\n{line}\n");
    let pos = |column: usize| json!({"line": 1, "character": column});
    let range = |column: usize| json!({"start": pos(column), "end": pos(column + 1)});
    let first = line.find("x=1").unwrap();
    let second = line.find("x=2").unwrap();
    let last = line.rfind('x').unwrap();

    let mut state = LspState::default();
    let open = json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {
            "uri": uri, "languageId": "axiom", "version": 1, "text": text
        }}
    });
    handle_lsp_message(&mut state, &open.to_string());
    let mut request = |id: u64, method: &str, params: Value| {
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let replies = handle_lsp_message(&mut state, &msg.to_string());
        assert_eq!(replies.len(), 1, "{replies:?}");
        serde_json::from_str::<Value>(&replies[0]).unwrap()
    };

    let rename = request(
        1,
        "textDocument/rename",
        json!({"textDocument": {"uri": uri}, "position": pos(first), "newName": "outer"}),
    );
    assert_eq!(
        rename["result"]["changes"],
        json!({(uri): [{"range": range(first), "newText": "outer"}]}),
        "{rename}"
    );
    let definition = request(
        2,
        "textDocument/definition",
        json!({"textDocument": {"uri": uri}, "position": pos(last)}),
    );
    assert_eq!(
        definition["result"],
        json!({"uri": uri, "range": range(second)}),
        "{definition}"
    );
}

#[test]
fn rename_preserves_constructor_keywords_in_nested_interpolations() {
    let uri = "file:///marker.ax";
    for expr in [
        r#"f"{new P { x: new }.x}""#,
        r#"f"{f\"{new P { x: new }.x}\"}""#,
    ] {
        let line = format!("fn f(new: u64) -> str {{ let z__axiom_use_0Z0_=4; {expr} }}");
        let text = format!("module marker\nstruct P {{ x: u64 }}\n{line}\n");
        let pos = |column: usize| json!({"line": 2, "character": column});
        let edit = |at: usize| json!({"range": {"start": pos(at), "end": pos(at + 3)}, "newText": "count"});
        let param = line.find("new:").unwrap();
        let value = line.rfind("new").unwrap();
        let mut state = LspState::default();
        let open = json!({
            "jsonrpc": "2.0", "method": "textDocument/didOpen",
            "params": {"textDocument": {
                "uri": uri, "languageId": "axiom", "version": 1, "text": text
            }}
        });
        handle_lsp_message(&mut state, &open.to_string());
        let rename = json!({
            "jsonrpc": "2.0", "id": 1, "method": "textDocument/rename",
            "params": {"textDocument": {"uri": uri}, "position": pos(param), "newName": "count"}
        });
        let replies = handle_lsp_message(&mut state, &rename.to_string());
        assert_eq!(replies.len(), 1, "{expr}: {replies:?}");
        let reply: Value = serde_json::from_str(&replies[0]).unwrap();
        assert_eq!(
            reply["result"]["changes"],
            json!({(uri): [edit(param), edit(value)]}),
            "{expr}: {reply}"
        );
    }
}
