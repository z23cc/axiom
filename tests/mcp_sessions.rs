use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

struct Mcp {
    child: Child,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    fn start(flags: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .arg("mcp")
            .args(flags)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdout,
            id: 0,
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let request = json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params});
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("{request} returned {line:?}: {e}"));
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], self.id);
        reply
    }

    fn check_tools(&mut self, allow_tests: bool) {
        let reply = self.request("tools/list", json!({}));
        let mut ops = Vec::new();
        for tool in reply["result"]["tools"].as_array().unwrap() {
            if let Some(op) = tool["name"]
                .as_str()
                .unwrap()
                .strip_prefix("axiom_session_")
            {
                let schema = &tool["inputSchema"];
                assert_eq!(schema["type"], "object", "{tool}");
                assert!(schema["properties"].get("op").is_none(), "{tool}");
                ops.push(op);
            }
        }
        let mut expected = vec![
            "abort",
            "batch",
            "begin",
            "changes",
            "checkpoint",
            "commit",
            "head",
            "impact",
            "observe",
            "observe_transitive",
            "open",
            "patch",
            "preview",
            "read",
            "rebase",
            "restore",
        ];
        if allow_tests {
            expected.push("test");
        }
        ops.sort_unstable();
        assert_eq!(ops, expected);
    }

    fn call(&mut self, op: &str, args: Value) -> Value {
        self.request(
            "tools/call",
            json!({"name":format!("axiom_session_{op}"),"arguments":args}),
        )
    }

    fn ok(&mut self, op: &str, args: Value) -> Value {
        decode(&self.call(op, args), true)
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

fn decode(reply: &Value, ok: bool) -> Value {
    let result = &reply["result"];
    assert_eq!(result["isError"], !ok, "{reply}");
    let content = &result["content"][0];
    assert_eq!(content["type"], "text", "{reply}");
    let body: Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["ok"], ok, "{body}");
    body
}

#[test]
fn session_tools_publish_the_guarded_multi_file_preview() {
    let mut mcp = Mcp::start(&[]);
    mcp.check_tools(false);
    let mut files = json!({
        "main.ax":"module app\nimport prices;\nfn total() -> u64 { prices::amount() }\n",
        "prices.ax":"module prices\npub fn amount() -> u64 { 10 }\n"
    });
    let open = mcp.ok("open", json!({"entry":"main.ax","files":files}));
    assert_eq!(open["revision"], 0);
    let session = json!({"session":"a"});
    assert_eq!(mcp.ok("begin", session.clone())["base_revision"], 0);
    let observed = mcp.ok("observe_transitive", json!({"session":"a","name":"total"}));
    assert_eq!(observed["observed"], json!(["prices::amount", "total"]));
    let patch = mcp.ok(
        "patch",
        json!({
            "session":"a","kind":"replace_body","fn_name":"prices::amount","code":"{ 12 }"
        }),
    );
    assert!(patch["cache_hits"].is_u64());
    let impact = mcp.ok("impact", session.clone());
    assert_eq!(impact["writes"], json!(["prices::amount"]));
    assert_eq!(impact["direct_callers"], json!(["total"]));
    let mut preview = mcp.ok("preview", session);
    assert_eq!(preview["head_revision"], 0);
    assert_eq!(preview["revision"], 1);
    assert_eq!(preview["entry"], "main.ax");
    assert_eq!(preview["source"], files["main.ax"]);
    assert_eq!(mcp.ok("head", json!({}))["files"], files);
    files["prices.ax"] = json!("module prices\npub fn amount() -> u64 { 12 }\n");
    assert_eq!(preview["files"], files);
    assert_eq!(preview["digest"].as_str().unwrap().len(), 64);
    let commit = mcp.ok("commit", json!({
        "session":"a","expected_head":preview["head_revision"],"expected_digest":preview["digest"]
    }));
    assert_eq!(
        commit,
        json!({"ok":true,"revision":1,"digest":preview["digest"]})
    );
    preview.as_object_mut().unwrap().remove("head_revision");
    assert_eq!(mcp.ok("head", json!({})), preview);
}

const SOURCE: &str = r#"module demo
fn amount() -> u64 { 10 }
test "approved" { assert_eq(amount(), 12); }
"#;

fn draft(mcp: &mut Mcp) {
    mcp.ok("open", json!({"source":SOURCE}));
    mcp.ok("begin", json!({"session":"a"}));
    mcp.ok(
        "patch",
        json!({
            "session":"a","kind":"replace_body","fn_name":"amount","code":"{ 12 }"
        }),
    );
}

#[test]
fn session_tools_reject_disabled_tests_and_op_overrides_and_preserve_errors() {
    let mut mcp = Mcp::start(&[]);
    draft(&mut mcp);
    let disabled = mcp.call("test", json!({"session":"a"}));
    assert_eq!(disabled["error"]["code"], -32602, "{disabled}");
    let injected = mcp.call("read", json!({"session":"a","op":"abort"}));
    if let Some(error) = injected.get("error") {
        assert_eq!(error["code"], -32602, "{injected}");
    } else {
        assert_eq!(decode(&injected, false)["error"]["code"], "invalid_request");
    }
    let preview = mcp.ok("preview", json!({"session":"a"}));
    let failed = mcp.call(
        "commit",
        json!({
            "session":"a","expected_head":0,"expected_digest":"0".repeat(64)
        }),
    );
    let body = decode(&failed, false);
    assert_eq!(body["error"]["code"], "digest_mismatch");
    assert_eq!(body["error"]["actual"], preview["digest"]);
    assert!(!body["error"]["message"].as_str().unwrap().is_empty());
    assert_eq!(mcp.ok("head", json!({}))["source"], SOURCE);
}

#[cfg(unix)]
#[test]
fn allow_tests_runs_the_draft_without_publishing_it() {
    let mut mcp = Mcp::start(&["--allow-tests"]);
    mcp.check_tools(true);
    draft(&mut mcp);
    let session = json!({"session":"a"});
    let head = mcp.ok("head", json!({}));
    assert_eq!(head["source"], SOURCE);
    let preview = mcp.ok("preview", session.clone());
    let report = mcp.ok("test", session.clone());
    assert_eq!(report["success"], true, "{report}");
    assert_eq!(report["passed"], json!(["approved"]));
    assert_eq!(report["head_revision"], 0);
    assert_eq!(report["digest"], preview["digest"]);
    assert_eq!(mcp.ok("head", json!({})), head);
    assert_eq!(mcp.ok("preview", session), preview);
}

#[test]
fn declaration_edits_round_trip_through_mcp() {
    let mut mcp = Mcp::start(&[]);
    mcp.ok(
        "open",
        json!({"source":"module demo\nfn keep() -> u64 { 1 }\n"}),
    );
    mcp.ok("begin", json!({"session":"a"}));
    mcp.ok("batch", json!({"session":"a","edits":[
        {"kind":"add_fn","fn_name":"extra","code":"fn extra() -> u64 { keep() }"},
        {"kind":"add_test","test_name":"added","code":r#"test "added" { assert_eq(extra(), 1); }"#}
    ]}));
    mcp.ok("commit", json!({"session":"a"}));
    let first = mcp.ok("head", json!({}));
    assert!(first["source"].as_str().unwrap().contains("fn extra()"));
    mcp.ok("begin", json!({"session":"b"}));
    mcp.ok(
        "patch",
        json!({"session":"b","kind":"remove_test","test_name":"added"}),
    );
    mcp.ok(
        "patch",
        json!({"session":"b","kind":"remove_fn","fn_name":"extra"}),
    );
    mcp.ok("commit", json!({"session":"b"}));
    let last = mcp.ok("head", json!({}));
    let source = last["source"].as_str().unwrap();
    assert!(source.contains("fn keep()") && !source.contains("extra") && !source.contains("added"));
}
