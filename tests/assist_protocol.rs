use crate::support;

use axiom::acp::{McpState, handle_mcp_message};
use axiom::lsp::{LspState, handle_lsp_message};
use serde_json::{Value, json};

const IDENTITY: &str = "module identity
fn f(x: u64) -> u64 ensures |r| { r == x } { x }";
const PRIVATE: &str = "module product
fn f(x: u64, key: Secret<owner, u64>) -> u64 ensures |r| { r == x } {
    let k = audit declassify(key);
    if k == 0 { x } else { x +% 0 }
}";

fn reply(method: &str, params: Value) -> Value {
    let request = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
    let reply = handle_mcp_message(&mut McpState::default(), &request.to_string()).unwrap();
    let response: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(response["id"], 1);
    response
}

fn mcp(method: &str, params: Value) -> Value {
    reply(method, params)["result"].clone()
}

fn text(result: &Value) -> Value {
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn call(name: &str, arguments: Value) -> Value {
    text(&mcp(
        "tools/call",
        json!({"name":name, "arguments":arguments}),
    ))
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
    for arg in ["source", "session", "workspace_root", "file_path", "fn"] {
        assert_eq!(schema["properties"][arg]["type"], "string");
    }
    assert_eq!(schema["required"], json!(["fn"]));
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
    let prove = |key: &str, value: Value| {
        let arguments = json!({"source":IDENTITY, "fn":"f", (key):value});
        reply(
            "tools/call",
            json!({"name":"axiom_prove", "arguments":arguments}),
        )
    };
    for (key, value) in [("alethe", "evidence"), ("path", "input.ax")] {
        let error =
            json!({"code":-32602, "message":format!("axiom_prove: unknown argument '{key}'")});
        assert_eq!(prove(key, json!(value))["error"], error);
    }
    let refused = prove("noninterference", json!(true));
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let refused = text(&refused["result"]);
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"].as_str().is_some_and(|s| !s.is_empty()),
        "{refused}"
    );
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
    let [std, other] =
        [std, other].map(|source| call("axiom_check", json!({"source":source,"compact":false})));
    assert_eq!(other["tier0_diagnostics"][0]["code"], "LOAD_ERROR");
    assert_eq!(
        (&std["status"], &other["status"], &other["error"]),
        (
            &json!("OK"),
            &json!("FRONTEND_ERROR"),
            &json!(
                "module 'm' imports 'lib', which is not in the source that was given. Name its folder or file."
            )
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

#[test]
fn mcp_runs_only_a_program_that_passes_its_check() {
    let program = "module m
fn on_init(node: u64, n: u64) uses { Net } { if node == 0 { Net.send(1, 1, 100, 1001); } }
fn on_message(node: u64, sender: u64, kind: u64, payload: u64, msg_id: u64) uses { Net } {}
fn node_metric(node: u64) -> u64 { 0 }
fn f(x: u64) -> u64 requires { x < 50 } ensures |r| { r > x } { x + 1 }
test \"f\" { assert(f(1) == 2); }";
    let broken = format!("{program}\nfn wrong() -> u64 {{ \"text\" }}");
    let mut wrong = Vec::new();
    for (name, option) in [
        ("axiom_sim", "seeds"),
        ("axiom_cluster_sim", "seeds"),
        ("axiom_fuzz", "iters"),
        ("axiom_test", ""),
    ] {
        let run = |source: &str| {
            let mut arguments = json!({"source":source});
            if !option.is_empty() {
                arguments[option] = json!(2);
            }
            mcp("tools/call", json!({"name":name, "arguments":arguments}))
        };
        let (right, refused) = (run(program), run(&broken));
        let answer = text(&refused);
        let error = answer["error"].as_str().unwrap_or_default();
        let only_error = answer == json!({"ok":false, "error":error});
        if right["isError"] != false
            || refused["isError"] != true
            || !only_error
            || !error.contains("[RETURN_TYPE_MISMATCH]")
        {
            wrong.push((name, right, refused));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn mcp_names_a_test_without_a_check_and_does_not_count_it() {
    let source = "module m
fn f() -> u64 { 1 }
test \"right\" { assert(f() == 1); }
test \"nothing\" { }";
    let report = call("axiom_test", json!({"source":source,"compact":false}));
    assert_eq!(
        (&report["passed"], &report["failed"]),
        (&json!(1), &json!(0)),
        "{report}"
    );
    assert_eq!(report["without_a_check"], json!(["nothing"]));
}

#[test]
fn mcp_refuses_a_source_together_with_a_folder() {
    let source = "module a\nfn main() -> u64 { 1 }";
    let root = std::env::temp_dir().join(format!("axiom-mcp-root-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.ax"), source).unwrap();
    let mut wrong = Vec::new();
    for (name, extra) in [
        ("axiom_context_pack", None),
        ("axiom_infer_specs", None),
        ("axiom_heal_workspace", None),
        ("axiom_impact", Some("symbol")),
        ("axiom_repo_map", None),
    ] {
        let mut arguments = json!({"source":source, "root":root});
        if let Some(extra) = extra {
            arguments[extra] = json!("main");
        }
        let result = mcp("tools/call", json!({"name":name, "arguments":arguments}));
        let error = json!({"ok":false, "error":"give either 'source' or 'root'"});
        if (&result["isError"], text(&result)) != (&json!(true), error) {
            wrong.push((name, result));
        }
    }
    std::fs::remove_dir_all(&root).unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn both_formatters_keep_comments() {
    let source = "// first
module m
fn f(a:u64)->u64{a+1} // second
fn g(a:u64)->u64{
    // third
    a
}
";
    let uri = "file:///comments.ax";
    let document = json!({"uri":uri, "languageId":"axiom", "version":1, "text":source});
    let open = json!({"jsonrpc":"2.0", "method":"textDocument/didOpen",
        "params":{"textDocument":document}});
    let format = json!({"jsonrpc":"2.0", "id":1, "method":"textDocument/formatting",
        "params":{"textDocument":{"uri":uri}}});
    let mut state = LspState::default();
    handle_lsp_message(&mut state, &open.to_string());
    let replies = handle_lsp_message(&mut state, &format.to_string());
    let edits: Value = serde_json::from_str(&replies[0]).unwrap();
    let tool = call("axiom_fmt", json!({"source":source}));
    for formatted in [&edits["result"][0]["newText"], &tool["formatted"]] {
        let formatted = formatted.as_str().unwrap();
        for part in ["// first", "// second", "// third", "fn f(a: u64) -> u64"] {
            assert!(formatted.contains(part), "no {part}: {formatted}");
        }
    }
}

#[test]
fn mcp_check_reports_parse_errors_like_the_cli_and_returns_type_errors_normally() {
    let check = |source: &str| {
        mcp(
            "tools/call",
            json!({"name":"axiom_check", "arguments":{"source":source,"compact":false}}),
        )
    };
    let source = "module m
enum Door { Open, Shut }
fn main() -> u64 { match Door.Open { Shut => 2 } }";
    let (out, _) = support::cli(source, &["check", "--json"], 1);
    let cli: Value = serde_json::from_str(&out).unwrap();
    let result = check(source);
    assert_eq!(result["isError"], true, "{result}");
    let report = text(&result);
    assert_eq!(report["ok"], false);
    assert!(report["error"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(report["status"], "FRONTEND_ERROR");
    let error = &report["tier0_diagnostics"][0];
    assert_eq!(error["file"], "<source>");
    assert_eq!(error["code"], "PARSE_ERROR");
    for key in ["code", "line", "col"] {
        assert_eq!(error[key], cli["tier0_diagnostics"][0][key], "{key}");
    }

    let result = check("module m\nfn main() -> u64 { \"text\" }");
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(text(&result)["status"], "TIER0_ERROR");
}
