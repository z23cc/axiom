use axiom::acp::{handle_mcp_message, McpState};
use serde_json::{json, Value};

const GUIDE: &str = r#"module guide
/// Keep café unchanged.
/// ```axiom
/// assert_eq(identity(7), 8);
/// ```
pub fn identity(x: u64) -> u64
    requires { x > 0 }
    ensures |r| { r == x }
{ x }
priv fn hidden(x: u64) -> u64 { x }
pub fn logged(x: u64) -> u64 uses { Io } { x }
pub fn from_flag(x: bool) -> u64 { if x { 1 } else { 0 } }
pub fn to_flag(x: u64) -> bool { x > 0 }
"#;

fn request(state: &mut McpState, method: &str, params: Value) -> Value {
    let msg = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
    let reply = handle_mcp_message(state, &msg.to_string()).unwrap();
    let response: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], 1);
    response
}

fn call(state: &mut McpState, action: &str, args: Value) -> Value {
    request(
        state,
        "tools/call",
        json!({"name":format!("axiom_doc_{action}"), "arguments":args}),
    )
}

fn content(reply: &Value, failed: bool) -> &str {
    assert!(reply.get("error").is_none(), "{reply}");
    let result = &reply["result"];
    assert_eq!(result["isError"], failed, "{reply}");
    assert_eq!(result["content"][0]["type"], "text");
    result["content"][0]["text"].as_str().unwrap()
}

fn query(state: &mut McpState, action: &str, args: Value) -> Value {
    let reply = call(state, action, args);
    let data: Value = serde_json::from_str(content(&reply, false)).unwrap();
    assert_eq!(data["schema"], "axiom.doc.query.v1");
    assert!(data["results"].is_array(), "{data}");
    data
}

#[test]
fn catalog_exposes_six_flat_inline_doc_tools() {
    let reply = request(&mut McpState::default(), "tools/list", json!({}));
    let mut actions = Vec::new();
    for tool in reply["result"]["tools"].as_array().unwrap() {
        let Some(action) = tool["name"].as_str().unwrap().strip_prefix("axiom_doc_") else {
            continue;
        };
        actions.push(action);
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object");
        let fields = &schema["properties"];
        for (key, ty) in [
            ("text", "string"),
            ("source", "string"),
            ("public_only", "boolean"),
        ] {
            assert_eq!(fields[key]["type"], ty, "{tool}");
        }
        for key in [
            "action", "query", "path", "paths", "file", "root", "entry", "verify",
        ] {
            assert!(fields.get(key).is_none(), "{tool}");
        }
        let required = schema["required"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if action == "search" {
            assert!(required.is_empty(), "{tool}");
            for key in ["kind", "module", "effect", "input", "returns"] {
                assert_eq!(fields[key]["type"], "string", "{tool}");
            }
            assert_eq!(fields["pure"]["type"], "boolean");
            assert_eq!(fields["limit"]["type"], "integer");
        } else {
            assert_eq!(required, &[json!("text")], "{tool}");
        }
        if action == "context" {
            assert_eq!(fields["level"]["type"], "string");
            assert_eq!(fields["budget"]["type"], "integer");
        }
    }
    actions.sort_unstable();
    assert_eq!(
        actions,
        [
            "context",
            "contracts",
            "examples",
            "related",
            "search",
            "show"
        ]
    );
}

#[test]
fn omitted_source_uses_the_embedded_library() {
    let state = &mut McpState::default();
    let hits = query(
        state,
        "search",
        json!({"text":"clamp","module":"std_math","limit":1}),
    );
    let symbol = &hits["results"][0];
    assert_eq!(symbol["path"], "std_math::clamp");
    let shown = query(state, "show", json!({"text":symbol["id"]}));
    assert_eq!(shown["results"][0], *symbol);
}

#[test]
fn search_without_text_combines_filters_and_limits_after_counting() {
    let state = &mut McpState::default();
    let mut args = json!({"source":GUIDE,"kind":"fn","module":"guide","input":"u64",
                          "returns":"u64","pure":true,"limit":1});
    let hits = query(state, "search", args.clone());
    assert_eq!(hits["total"], 2);
    assert_eq!(hits["results"].as_array().unwrap().len(), 1);
    assert_eq!(hits["truncated"], true);
    args["public_only"] = json!(true);
    let public = query(state, "search", args.clone());
    assert_eq!(public["total"], 1);
    assert_eq!(public["results"][0]["path"], "guide::identity");
    assert_eq!(public["truncated"], false);
    args["module"] = json!("other");
    assert_eq!(query(state, "search", args)["total"], 0);
    let io = query(state, "search", json!({"source":GUIDE,"effect":"Io"}));
    assert_eq!(io["total"], 1);
    assert_eq!(io["results"][0]["path"], "guide::logged");
}

#[test]
fn inline_queries_return_contracts_examples_and_budgeted_context_without_execution() {
    let state = &mut McpState::default();
    let mut args = json!({"source":GUIDE, "text":"guide::identity"});
    let shown = query(state, "show", args.clone());
    let symbol = &shown["results"][0];
    assert_eq!(symbol["path"], "guide::identity");
    assert!(symbol["docs"].as_str().unwrap().contains("café"));
    let contracts = query(state, "contracts", args.clone());
    assert_eq!(contracts["id"], symbol["id"]);
    let row = &contracts["results"][0];
    assert_eq!(row["requires"], json!(["x > 0"]));
    assert_eq!(row["ensures"], json!(["|r| r == x"]));
    assert_eq!(row["verification"], "not_checked");
    let examples = query(state, "examples", args.clone());
    assert_eq!(examples["id"], symbol["id"]);
    assert_eq!(examples["results"][0]["line"], 4);
    assert_eq!(
        examples["results"][0]["code"].as_str().unwrap().trim(),
        "assert_eq(identity(7), 8);"
    );

    args["level"] = json!("deep");
    args["budget"] = json!(4000);
    let deep = query(state, "context", args.clone());
    assert_eq!(deep["level"], "deep");
    assert_eq!(deep["results"][0], *symbol);
    args["budget"] = json!(100);
    let small = query(state, "context", args);
    assert_eq!(small["truncated"], true);
    assert_eq!(small["results"], json!([]));
}

#[test]
fn related_resolves_a_type_id_to_its_method() {
    let state = &mut McpState::default();
    let source = "module shapes
pub struct Rect { w: u64 }
impl Rect { pub fn width(self) -> u64 { self.w } }";
    let rect = query(
        state,
        "show",
        json!({"source":source,"text":"shapes::Rect"}),
    );
    let related = query(state, "related", json!({"source":source,"text":rect["id"]}));
    assert_eq!(related["id"], rect["id"]);
    assert!(
        related["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["path"] == "shapes::Rect.width"),
        "{related}"
    );
}

#[test]
fn editing_inline_source_in_one_session_replaces_docs_and_removed_symbols() {
    let state = &mut McpState::default();
    let original = "module guide\n/// first\npub fn alpha() -> u64 { 1 }";
    let edited = original.replace("first", "later");
    for (source, expected) in [(original, "first"), (edited.as_str(), "later")] {
        let data = query(state, "show", json!({"source":source, "text":"alpha"}));
        assert_eq!(
            data["results"][0]["docs"].as_str().unwrap().trim(),
            expected
        );
    }
    let renamed = edited.replace("alpha", "bravo");
    let missing = call(state, "show", json!({"source":renamed,"text":"alpha"}));
    assert!(
        content(&missing, true).contains("symbol not found"),
        "{missing}"
    );
    let hits = query(state, "search", json!({"source":renamed,"text":"bravo"}));
    assert_eq!(hits["results"][0]["path"], "guide::bravo");
}

#[test]
fn invalid_arguments_cannot_override_the_action_or_access_paths_or_verification() {
    let state = &mut McpState::default();
    for (key, value) in [
        ("action", json!("show")),
        ("query", json!({})),
        ("path", json!("main.ax")),
        ("paths", json!(["main.ax"])),
        ("file", json!("main.ax")),
        ("root", json!(".")),
        ("entry", json!("main.ax")),
        ("verify", json!(true)),
        ("public_only", json!("true")),
        ("source", json!(["main.ax"])),
        ("text", json!(false)),
        ("limit", json!(-1)),
    ] {
        let mut args = json!({"source":GUIDE, "text":"identity"});
        args[key] = value;
        let reply = call(state, "search", args);
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        assert!(
            reply["error"]["message"].as_str().unwrap().contains(key),
            "{reply}"
        );
    }
    for action in ["show", "contracts", "examples", "context", "related"] {
        let reply = call(state, action, json!({"source":GUIDE}));
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        assert!(
            reply["error"]["message"].as_str().unwrap().contains("text"),
            "{reply}"
        );
    }
}

#[test]
fn public_only_requires_inline_source_even_when_false() {
    for flag in [true, false] {
        let reply = call(
            &mut McpState::default(),
            "search",
            json!({"public_only":flag}),
        );
        let message = if let Some(error) = reply.get("error") {
            assert_eq!(error["code"], -32602);
            error["message"].as_str().unwrap()
        } else {
            content(&reply, true)
        };
        assert!(message.contains("source"), "{reply}");
    }
}
