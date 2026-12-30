mod support;

use axiom::acp::{handle_mcp_message, McpState};
use axiom::lsp::{handle_lsp_message, LspState};
use serde_json::{json, Value};

const IDENTITY: &str = "module identity
fn f(x: u64) -> u64 ensures |r| { r == x } { x }";
const PRIVATE: &str = "module product
fn f(x: u64, key: Secret<owner, u64>) -> u64 ensures |r| { r == x } {
    let k = audit declassify(key);
    if k == 0 { x } else { x +% 0 }
}";

fn mcp(method: &str, params: Value) -> Value {
    let request = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
    let reply = handle_mcp_message(&mut McpState::default(), &request.to_string()).unwrap();
    let response: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(response["id"], 1);
    response["result"].clone()
}

fn call(name: &str, arguments: Value) -> Value {
    let result = mcp("tools/call", json!({"name":name, "arguments":arguments}));
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn mcp_discovery_distinguishes_cli_guidance_from_callable_options() {
    let list = mcp("tools/list", json!({}));
    let tool = |name: &str| {
        list["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    for (name, flag, option) in [
        ("axiom_prove", "--noninterference", "noninterference"),
        ("axiom_holes", "--live", "live"),
        ("axiom_check", "--strength", "check_strength"),
    ] {
        let t = tool(name);
        assert!(t["description"].as_str().unwrap().contains(flag), "{t}");
        assert_eq!(
            t["inputSchema"]["properties"][option]["type"], "boolean",
            "{t}"
        );
    }
    let proof = tool("axiom_prove");
    assert!(proof["description"].as_str().unwrap().contains("--alethe"));
    let schema = &proof["inputSchema"];
    for arg in ["source", "fn"] {
        assert_eq!(schema["properties"][arg]["type"], "string");
        assert!(schema["required"].as_array().unwrap().contains(&json!(arg)));
    }
    for arg in ["alethe", "path"] {
        assert!(schema["properties"].get(arg).is_none());
    }
    assert_eq!(
        tool("axiom_captures")["inputSchema"]["properties"]["source"]["type"],
        "string"
    );
}

#[test]
fn mcp_prove_selects_the_requested_property_and_rejects_file_options() {
    let ordinary = call("axiom_prove", json!({"source":IDENTITY, "fn":"f"}));
    assert_eq!(ordinary["status"], "PROVEN", "{ordinary}");
    assert_eq!(ordinary["property"], "tier1");
    let independent = call(
        "axiom_prove",
        json!({"source":PRIVATE, "fn":"f", "noninterference":true}),
    );
    assert_eq!(independent["status"], "PROVEN", "{independent}");
    assert_eq!(independent["property"], "public_return_independence");

    // Each request would prove successfully if the extra argument were ignored.
    for (key, value) in [
        ("alethe", json!("evidence")),
        ("path", json!("input.ax")),
        ("noninterference", json!(true)),
    ] {
        let result = call(
            "axiom_prove",
            json!({"source":IDENTITY, "fn":"f", (key):value}),
        );
        assert!(
            result["error"].as_str().is_some_and(|s| !s.is_empty()),
            "{key}: {result}"
        );
        assert_ne!(result["status"], "PROVEN");
    }
}

#[test]
fn mcp_captures_returns_the_cli_report() {
    let source = "module capture\nfn identity(s: str) -> str { s }";
    let (stdout, _) = support::cli(source, &["captures", "--json"], 0);
    let report = call("axiom_captures", json!({"source":source}));
    assert_eq!(report, serde_json::from_str::<Value>(&stdout).unwrap());
    assert_eq!(report["functions"][0]["name"], "identity");
}

#[test]
fn mcp_check_links_the_standard_library_and_refuses_other_imports() {
    let std = "module m\nimport std_math;\nfn main() -> i64 { std_math::max(1, 2) }";
    let other = "module m\nimport lib;\nfn main() -> u64 { 1 }";
    let [std, other] = [std, other].map(|source| call("axiom_check", json!({"source":source})));
    assert_eq!(
        (&std["status"], &other["status"], &other["error"]),
        (
            &json!("OK"),
            &Value::Null,
            &json!("module 'm' imports 'lib', which is not in the source that was given. Name its folder or file.")
        )
    );
}

#[cfg(unix)]
#[test]
fn mcp_symbols_reads_each_file_of_a_folder_with_a_link_to_itself_once() {
    let root = std::env::temp_dir().join(format!("axiom-mcp-link-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.ax"), "module a\nfn main() -> u64 { 1 }").unwrap();
    std::os::unix::fs::symlink(".", root.join("again")).unwrap();
    let symbols = call("axiom_symbols", json!({"root":root}));
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(
        (&symbols["files_indexed"], &symbols["count"]),
        (&json!(1), &json!(1))
    );
}

#[test]
fn lsp_hover_and_disabled_actions_offer_guidance_without_applying_changes() {
    let hole = "module draft\nfn f(x: u64) -> u64 { ?answer }";
    let complete = ["--alethe", "--noninterference", "captures", "--strength"];
    for (source, hints) in [(PRIVATE, complete.as_slice()), (hole, &["--live"][..])] {
        let mut state = LspState::default();
        let uri = "file:///assist.ax";
        let open = json!({"jsonrpc":"2.0", "method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":uri, "languageId":"axiom", "version":1, "text":source}}});
        handle_lsp_message(&mut state, &open.to_string());
        let mut request = |id: u64, method: &str, mut params: Value| {
            params["textDocument"] = json!({"uri":uri});
            let msg = json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params});
            let replies = handle_lsp_message(&mut state, &msg.to_string());
            let reply: Value = serde_json::from_str(&replies[0]).unwrap();
            assert_eq!(reply["id"], id);
            reply["result"].clone()
        };
        let position = json!({"line":1, "character":3});
        let hover = request(1, "textDocument/hover", json!({"position":position}));
        let markdown = hover["contents"]["value"].as_str().unwrap();
        let actions = request(
            2,
            "textDocument/codeAction",
            json!({
                "range":{"start":position, "end":position}, "context":{"diagnostics":[]}
            }),
        );
        for &hint in hints {
            assert!(markdown.contains(hint), "missing {hint}: {markdown}");
            let mut found = false;
            for action in actions.as_array().unwrap() {
                if action["title"].as_str().unwrap().contains(hint) {
                    found = true;
                    assert!(
                        action["disabled"]["reason"]
                            .as_str()
                            .is_some_and(|s| !s.trim().is_empty()),
                        "{action}"
                    );
                    assert!(
                        action.get("edit").is_none() && action.get("command").is_none(),
                        "{action}"
                    );
                }
            }
            assert!(found, "missing {hint}: {actions}");
        }
    }
}
