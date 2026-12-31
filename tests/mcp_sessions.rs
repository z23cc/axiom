use serde_json::{Value, json};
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

    fn full() -> Self {
        Self::start(&["--profile", "full"])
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
                match op {
                    "open_workspace" => assert_eq!(schema["required"], json!(["root"])),
                    "edit_and_verify" => {
                        assert_eq!(schema["required"], json!(["session", "edits"]))
                    }
                    "add_fn" => assert_eq!(schema["required"], json!(["session", "code"])),
                    "plan_add_param" => {
                        assert_eq!(
                            schema["required"],
                            json!(["session", "name", "new_name", "param", "default_value"])
                        );
                        assert_eq!(schema["properties"]["param"]["type"], "string");
                        assert_eq!(
                            schema["properties"]["default_value"],
                            json!({"type":"integer","minimum":0,"maximum":u64::MAX})
                        );
                    }
                    "plan_rename" => {
                        assert_eq!(schema["required"], json!(["session", "name", "new_name"]));
                        assert_eq!(schema["properties"]["new_name"]["type"], "string");
                    }
                    "migrate_fn" => {
                        assert_eq!(
                            schema["required"],
                            json!(["session", "name", "symbol_id", "code", "callers"])
                        );
                        let props = &schema["properties"];
                        assert_eq!(props["symbol_id"]["pattern"], "^[0-9a-f]{64}$");
                        assert_eq!(props["callers"]["minItems"], 0);
                        let caller = &props["callers"]["items"];
                        assert_eq!(caller["required"], json!(["fn_name", "code"]));
                        assert_eq!(caller["additionalProperties"], false);
                    }
                    "history" => {
                        assert_eq!(schema["required"], json!([]));
                        assert_eq!(schema["properties"]["since"]["maximum"], u64::MAX);
                        assert_eq!(
                            schema["properties"]["limit"],
                            json!({"type":"integer","minimum":1,"maximum":128})
                        );
                    }
                    "commit" => {
                        assert_eq!(schema["properties"]["commit_id"]["maxLength"], 128);
                        assert_eq!(
                            schema["dependentRequired"]["commit_id"],
                            json!(["expected_head", "expected_digest"])
                        );
                    }
                    "receipt" => assert_eq!(schema["required"], json!(["commit_id"])),
                    "restore_body" => {
                        assert_eq!(schema["required"], json!(["session", "name", "checkpoint"]));
                        assert_eq!(schema["properties"]["checkpoint"]["type"], "object");
                    }
                    "symbols" => assert_eq!(schema["required"], json!(["session"])),
                    "symbol" | "dependents" => {
                        assert_eq!(schema["required"], json!(["session", "name"]));
                    }
                    _ => {}
                }
                ops.push(op);
            }
        }
        let mut expected = vec![
            "abort",
            "add_fn",
            "add_struct",
            "batch",
            "begin",
            "changes",
            "checkpoint",
            "commit",
            "dependents",
            "flush",
            "head",
            "history",
            "impact",
            "migrate_fn",
            "observe",
            "observe_transitive",
            "open",
            "open_workspace",
            "patch",
            "plan_add_param",
            "plan_rename",
            "preview",
            "read",
            "rebase",
            "receipt",
            "restore",
            "restore_body",
            "symbol",
            "symbols",
        ];
        if allow_tests {
            expected.extend(["edit_and_verify", "test"]);
            expected.sort_unstable();
        }
        ops.sort_unstable();
        assert_eq!(ops, expected);
    }

    fn tool(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name":name,"arguments":args}))
    }

    fn report(&mut self, name: &str, args: Value) -> Value {
        let reply = self.tool(name, args);
        let result = &reply["result"];
        assert_eq!(result["isError"], false, "{reply}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn call(&mut self, op: &str, args: Value) -> Value {
        self.tool(&format!("axiom_session_{op}"), args)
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
fn default_profile_lists_and_dispatches_a_single_session_tool() {
    let mut mcp = Mcp::start(&[]);
    let list = mcp.request("tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!((8..=10).contains(&tools.len()), "{list}");
    let schema = |name: &str| {
        &tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("missing {name}"))["inputSchema"]
    };
    let session = schema("axiom_session");
    assert!(
        session["required"]
            .as_array()
            .unwrap()
            .contains(&json!("op"))
    );
    assert!(
        tools
            .iter()
            .all(|t| !t["name"].as_str().unwrap().starts_with("axiom_session_"))
    );
    for name in ["axiom_check", "axiom_test", "axiom_impact"] {
        let props = &schema(name)["properties"];
        assert_eq!(props["compact"]["type"], "boolean", "{name}");
        assert_eq!(props["only_errors"]["type"], "boolean", "{name}");
        assert_eq!(props["focus_symbols"]["type"], "array", "{name}");
        assert_eq!(props["focus_symbols"]["items"]["type"], "string", "{name}");
        assert_eq!(props["max_items"]["type"], "integer", "{name}");
        assert_eq!(props["max_items"]["minimum"], 1, "{name}");
    }

    let opened = mcp.tool("axiom_session", json!({"op":"open","source":SOURCE}));
    assert_eq!(decode(&opened, true)["revision"], 0);
    let hidden = mcp.call("head", json!({}));
    assert_eq!(hidden["error"]["code"], -32602, "{hidden}");
    let head = mcp.tool("axiom_session", json!({"op":"head"}));
    assert_eq!(decode(&head, true)["source"], SOURCE);
}

#[test]
fn invalid_profile_is_rejected_before_serving_requests() {
    let output = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args(["mcp", "--profile", "unknown"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("profile"),
        "{output:?}"
    );
}

#[test]
fn report_filters_reject_invalid_types_and_nonpositive_limits() {
    let mut mcp = Mcp::start(&[]);
    for tool in ["axiom_check", "axiom_test", "axiom_impact"] {
        for mut args in [
            json!({"compact":"true"}),
            json!({"only_errors":1}),
            json!({"focus_symbols":"amount"}),
            json!({"focus_symbols":["amount",1]}),
            json!({"max_items":0}),
            json!({"max_items":-1}),
            json!({"max_items":1.5}),
        ] {
            args["source"] = json!(SOURCE);
            if tool == "axiom_impact" {
                args["symbol"] = json!("amount");
            }
            let reply = mcp.tool(tool, args.clone());
            assert_eq!(reply["error"]["code"], -32602, "{tool} {args}: {reply}");
        }
    }
}

#[test]
fn compact_check_keeps_errors_and_only_requested_symbols() {
    let mut mcp = Mcp::start(&[]);
    let source = "module demo
fn amount() -> u64 ensures |r| { r == 1 } { 1 }
fn total() -> u64 { amount() }";
    let compact = mcp.report("axiom_check", json!({"source":source}));
    assert_eq!(compact["status"], "OK", "{compact}");
    assert!(compact.get("symbols").is_none(), "{compact}");
    assert!(compact["proof_rechecks"][0].is_null(), "{compact}");
    let full = mcp.report("axiom_check", json!({"source":source,"compact":false}));
    assert_eq!(full["proof_rechecks"][0]["result"], "AGREES", "{full}");
    let functions: Vec<_> = full["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["kind"] == "fn")
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    assert_eq!(functions, ["amount", "total"]);
    let focused = mcp.report(
        "axiom_check",
        json!({"source":source,"focus_symbols":["total"]}),
    );
    assert_eq!(focused["symbols"].as_array().unwrap().len(), 1);
    assert_eq!(focused["symbols"][0]["name"], "total");
    let errors = mcp.report(
        "axiom_check",
        json!({"source":source,"compact":false,"only_errors":true}),
    );
    assert!(errors["proof_rechecks"][0].is_null(), "{errors}");

    let bad = "module demo\nfn amount() -> u64 { \"text\" }\nfn total() -> u64 { false }";
    let report = mcp.report("axiom_check", json!({"source":bad}));
    assert_eq!(report["tier0_diagnostics"].as_array().unwrap().len(), 2);
    assert_eq!(
        report["tier0_diagnostics"][0]["code"], "RETURN_TYPE_MISMATCH",
        "{report}"
    );
    let limited = mcp.report("axiom_check", json!({"source":bad,"max_items":1}));
    assert_eq!(limited["tier0_diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(limited["truncated"], true, "{limited}");
}

#[test]
fn compact_test_keeps_failures_and_marks_truncation() {
    let mut mcp = Mcp::start(&[]);
    let source = r#"module demo
fn amount() -> u64 { 10 }
test "right" { assert(amount() == 10); }
test "first" { assert(amount() == 11); }
test "second" { assert(amount() == 12); }
test "empty" { }"#;
    let compact = mcp.report("axiom_test", json!({"source":source}));
    assert!(compact.get("passed").is_none(), "{compact}");
    assert_eq!(compact["failures"].as_array().unwrap().len(), 2);
    let full = mcp.report("axiom_test", json!({"source":source,"compact":false}));
    assert_eq!(full["passed"], 1);
    assert_eq!(full["failed"], 2);
    assert_eq!(full["without_a_check"], json!(["empty"]));
    assert_eq!(full["failures"], compact["failures"]);
    let errors = mcp.report("axiom_test", json!({"source":source,"only_errors":true}));
    assert!(errors.get("without_a_check").is_none(), "{errors}");
    assert_eq!(errors["failures"], full["failures"]);
    let focused = mcp.report(
        "axiom_test",
        json!({"source":source,"focus_symbols":["second"]}),
    );
    assert_eq!(focused["failures"], json!([full["failures"][1]]));
    let limited = mcp.report("axiom_test", json!({"source":source,"max_items":1}));
    assert_eq!(limited["failures"], json!([full["failures"][0]]));
    assert_eq!(limited["truncated"], true, "{limited}");
}

#[test]
fn compact_impact_keeps_affected_callers_and_tests() {
    let mut mcp = Mcp::start(&[]);
    let source = r#"module demo
fn amount() -> u64 { 10 }
fn total() -> u64 { amount() }
fn subtotal() -> u64 { amount() }
test "affected" { assert(total() == 10); }
test "unrelated" { assert(true); }"#;
    let mut impact = |mut options: Value| {
        options["source"] = json!(source);
        options["symbol"] = json!("amount");
        mcp.report("axiom_impact", options)
    };
    let compact = impact(json!({}));
    assert_eq!(compact["direct_callers"], json!(["subtotal", "total"]));
    assert_eq!(compact["affected_tests"], json!(["affected"]));
    assert!(compact.get("repo_tokens_est").is_none(), "{compact}");
    let full = impact(json!({"compact":false}));
    assert!(full["repo_tokens_est"].is_u64(), "{full}");
    assert_eq!(full["direct_callers"], compact["direct_callers"]);
    let errors = impact(json!({"only_errors":true}));
    assert_eq!(errors, json!({"symbol":"amount","found":true}));
    let focused = impact(json!({"focus_symbols":["subtotal"]}));
    assert_eq!(focused["direct_callers"], json!(["subtotal"]));
    let limited = impact(json!({"max_items":1}));
    assert_eq!(limited["direct_callers"], json!(["subtotal"]));
    assert_eq!(limited["truncated"], true, "{limited}");
}

fn prices_session(files: Value) -> Mcp {
    let mut mcp = Mcp::start(&[]);
    let open = json!({"op":"open","entry":"prices.ax","files":files});
    decode(&mcp.tool("axiom_session", open), true);
    let begin = json!({"op":"begin","session":"a"});
    decode(&mcp.tool("axiom_session", begin), true);
    mcp
}

#[test]
fn session_impact_follows_an_import_alias_in_a_direct_test_call() {
    let mut mcp = prices_session(json!({
        "rates.ax": "module rates\npub fn fee() -> u64 { 1 }\n",
        "prices.ax": r#"module prices
import rates as p;
test "check" { assert_eq(p::fee(), 1); }
"#
    }));
    let impact = mcp.report("axiom_impact", json!({"session":"a","symbol":"fee"}));
    assert_eq!(impact["affected_tests"], json!(["check"]), "{impact}");
}

#[test]
fn session_impact_requires_qualification_and_keeps_same_named_functions_separate() {
    let mut mcp = prices_session(json!({
        "rates.ax": "module rates\npub fn fee() -> u64 { 1 }\n",
        "taxes.ax": "module taxes\npub fn fee() -> u64 { 2 }\n",
        "prices.ax": r#"module prices
import rates as p;
import taxes as t;
test "check" { assert_eq(p::fee(), 1); }
test "tax" { assert_eq(t::fee(), 2); }
"#
    }));
    let ambiguous = mcp.tool("axiom_impact", json!({"session":"a","symbol":"fee"}));
    assert_eq!(ambiguous["result"]["isError"], true, "{ambiguous}");
    for (symbol, test) in [("rates::fee", "check"), ("taxes::fee", "tax")] {
        let impact = mcp.report("axiom_impact", json!({"session":"a","symbol":symbol}));
        assert_eq!(
            impact["affected_tests"],
            json!([test]),
            "{symbol}: {impact}"
        );
    }
}

#[test]
fn session_tools_publish_the_guarded_multi_file_preview() {
    let mut mcp = Mcp::full();
    mcp.check_tools(false);
    let mut files = json!({
        "main.ax":"module app\nimport prices;\nfn total() -> u64 { prices::amount() }\n",
        "prices.ax":"module prices\npub fn amount() -> u64 { 10 }\n"
    });
    let open = mcp.ok("open", json!({"entry":"main.ax","files":files}));
    assert_eq!(open["revision"], 0);
    let session = json!({"session":"a"});
    assert_eq!(mcp.ok("begin", session.clone())["base_revision"], 0);
    let list = mcp.ok("symbols", session.clone());
    assert_eq!(list["symbols"], json!(["prices::amount", "total"]));
    let function = mcp.ok("symbol", json!({"session":"a","name":"prices::amount"}));
    assert_eq!(function["path"], "prices.ax");
    assert_eq!(function["code"], "pub fn amount() -> u64 { 10 }");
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
    let missing_guard = mcp.call(
        "commit",
        json!({"session":"a","expected_head":0,"commit_id":"prices-1"}),
    );
    assert_eq!(
        decode(&missing_guard, false)["error"]["code"],
        "invalid_request"
    );
    let commit = mcp.ok("commit", json!({
        "session":"a","expected_head":preview["head_revision"],"expected_digest":preview["digest"],
        "commit_id":"prices-1"
    }));
    assert_eq!(
        commit,
        json!({"ok":true,"revision":1,"digest":preview["digest"]})
    );
    assert_eq!(mcp.ok("receipt", json!({"commit_id":"prices-1"})), commit);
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
fn plan_rename_leaves_the_draft_clean_and_predicts_the_migration_digest() {
    let mut mcp = Mcp::full();
    let source = "module demo\nfn fee() -> u64 { 2 }\nfn total() -> u64 { fee() }\nfn subtotal() -> u64 { fee() }\n";
    mcp.ok("open", json!({"source":source}));
    let session = json!({"session":"a"});
    mcp.ok("begin", session.clone());
    let before = mcp.ok("read", session.clone());
    let collision = mcp.call(
        "plan_rename",
        json!({"session":"a","name":"fee","new_name":"total"}),
    );
    assert_eq!(decode(&collision, false)["error"]["code"], "rejected");
    let plan = mcp.ok(
        "plan_rename",
        json!({"session":"a","name":"fee","new_name":"amount"}),
    );
    assert_eq!(mcp.ok("read", session.clone()), before);
    assert_eq!(plan["base_revision"], 0);
    assert_eq!(plan["name"], "fee");
    assert_eq!(plan["new_name"], "amount");
    assert_eq!(plan["symbol_id"].as_str().unwrap().len(), 64);
    assert!(plan["code"].as_str().unwrap().contains("fn amount()"));
    let callers = plan["callers"].as_array().unwrap();
    assert_eq!(callers.len(), 2);
    for (caller, name) in callers.iter().zip(["subtotal", "total"]) {
        assert_eq!(caller["fn_name"], name);
        assert!(caller["code"].as_str().unwrap().contains("amount()"));
    }
    mcp.ok(
        "migrate_fn",
        json!({
            "session":"a","name":plan["name"],"symbol_id":plan["symbol_id"],
            "code":plan["code"],"callers":plan["callers"]
        }),
    );
    let dirty = mcp.call(
        "plan_rename",
        json!({"session":"a","name":"total","new_name":"sum"}),
    );
    assert_eq!(decode(&dirty, false)["error"]["code"], "rejected");
    let preview = mcp.ok("preview", session);
    assert_eq!(preview["digest"], plan["digest"]);
    assert_eq!(mcp.ok("head", json!({}))["source"], source);
}

#[test]
fn plan_add_param_appends_a_literal_and_predicts_the_migration_digest() {
    let mut mcp = Mcp::full();
    let source = "module demo\nfn fee(x: u64) -> u64 { x }\nfn total() -> u64 { fee(3) }\n";
    mcp.ok("open", json!({"source":source}));
    let session = json!({"session":"a"});
    mcp.ok("begin", session.clone());
    let args = json!({
        "session":"a","name":"fee","new_name":"amount","param":"scale","default_value":7
    });
    let mut invalid = args.clone();
    invalid["default_value"] = json!(false);
    assert_eq!(mcp.call("plan_add_param", invalid)["error"]["code"], -32602);
    let mut collision = args.clone();
    collision["param"] = json!("x");
    let rejected = mcp.call("plan_add_param", collision);
    assert_eq!(decode(&rejected, false)["error"]["code"], "rejected");

    let plan = mcp.ok("plan_add_param", args);
    assert_eq!(mcp.ok("read", session.clone())["source"], source);
    assert_eq!(plan["name"], "fee");
    assert_eq!(plan["new_name"], "amount");
    let compact = |value: &Value| {
        value
            .as_str()
            .unwrap()
            .split_whitespace()
            .collect::<String>()
    };
    assert!(compact(&plan["code"]).contains("fnamount(x:u64,scale:u64)"));
    let callers = plan["callers"].as_array().unwrap();
    assert_eq!(callers.len(), 1);
    assert_eq!(callers[0]["fn_name"], "total");
    assert!(compact(&callers[0]["code"]).contains("amount(3,7)"));
    mcp.ok(
        "migrate_fn",
        json!({
            "session":"a","name":plan["name"],"symbol_id":plan["symbol_id"],
            "code":plan["code"],"callers":plan["callers"]
        }),
    );
    let preview = mcp.ok("preview", session);
    assert_eq!(preview["head_revision"], plan["base_revision"]);
    assert_eq!(preview["digest"], plan["digest"]);
    assert_eq!(mcp.ok("head", json!({}))["source"], source);
}

#[test]
fn migrate_fn_uses_draft_dependents_and_stages_the_caller_edits_together() {
    let mut mcp = Mcp::full();
    let source = "module demo\nfn fee() -> u64 { 2 }\nfn subtotal() -> u64 { fee() }\nfn total() -> u64 { subtotal() }\n";
    mcp.ok("open", json!({"source":source}));
    mcp.ok("begin", json!({"session":"a"}));
    let info = mcp.ok("dependents", json!({"session":"a","name":"fee"}));
    assert_eq!(info["name"], "fee");
    assert_eq!(info["path"], "main.ax");
    assert_eq!(info["symbol_id"].as_str().unwrap().len(), 64);
    assert_eq!(info["version"], 0);
    assert_eq!(info["base_revision"], 0);
    assert_eq!(info["direct_callers"], json!(["subtotal"]));
    assert_eq!(info["transitive_callers"], json!(["subtotal", "total"]));
    assert_eq!(info["conservative"], true);

    let rejected = mcp.call(
        "migrate_fn",
        json!({
            "session":"a", "name":"fee", "symbol_id":info["symbol_id"],
            "code":"fn fee() -> u64 { 3 }", "callers":[]
        }),
    );
    assert_eq!(decode(&rejected, false)["error"]["code"], "rejected");
    let migrated = mcp.ok(
        "migrate_fn",
        json!({
            "session":"a", "name":"fee", "symbol_id":info["symbol_id"],
            "code":"fn amount() -> u64 { 3 }",
            "callers":[{"fn_name":"subtotal", "code":"{ amount() }"}]
        }),
    );
    assert!(migrated["cache_hits"].is_u64());
    let draft = mcp.ok("read", json!({"session":"a"}));
    let text = draft["source"].as_str().unwrap();
    assert!(text.contains("fn amount()") && text.contains("{ amount() }"));
    assert!(!text.contains("fee()"));
    assert_eq!(mcp.ok("head", json!({}))["source"], source);

    mcp.ok("begin", json!({"session":"b"}));
    let leaf = mcp.ok("dependents", json!({"session":"b","name":"total"}));
    assert_eq!(leaf["direct_callers"], json!([]));
    let renamed = mcp.ok(
        "migrate_fn",
        json!({
            "session":"b", "name":"total", "symbol_id":leaf["symbol_id"],
            "code":"fn grand_total() -> u64 { subtotal() }", "callers":[]
        }),
    );
    assert!(renamed["cache_hits"].is_u64());
    let updated = mcp.ok("dependents", json!({"session":"b","name":"subtotal"}));
    assert_eq!(updated["direct_callers"], json!(["grand_total"]));
}

#[test]
fn restore_body_stages_an_older_body_without_replacing_the_head() {
    let mut mcp = Mcp::full();
    draft(&mut mcp);
    let saved = mcp.ok("checkpoint", json!({}));
    let args = json!({"session":"a","name":"amount","checkpoint":saved["checkpoint"]});
    let same_base = mcp.call("restore_body", args.clone());
    assert_eq!(decode(&same_base, false)["error"]["code"], "rejected");
    mcp.ok("commit", json!({"session":"a"}));
    mcp.ok("begin", json!({"session":"a"}));
    let head = mcp.ok("head", json!({}));
    assert_ne!(head["source"], SOURCE);
    let restored = mcp.ok("restore_body", args);
    assert!(restored["cache_hits"].is_u64());
    assert_eq!(mcp.ok("read", json!({"session":"a"}))["source"], SOURCE);
    assert_eq!(mcp.ok("head", json!({})), head);
}

#[test]
fn history_lists_only_published_commits_and_checks_page_size() {
    let mut mcp = Mcp::full();
    draft(&mut mcp);
    let empty = mcp.ok("history", json!({}));
    assert_eq!(empty["head_revision"], 0);
    assert_eq!(empty["entries"], json!([]));
    assert_eq!(empty["has_more"], false);
    assert!(empty.get("floor").is_some() && empty.get("next_since").is_some());
    for limit in [0, 129] {
        let invalid = mcp.call("history", json!({"limit":limit}));
        assert_eq!(invalid["error"]["code"], -32602, "{invalid}");
    }
    mcp.ok("commit", json!({"session":"a"}));
    let page = mcp.ok("history", json!({"since":0,"limit":1}));
    assert_eq!(page["head_revision"], 1);
    assert_eq!(page["entries"].as_array().unwrap().len(), 1);
    assert_eq!(page["has_more"], false);
}

#[test]
fn session_tools_reject_disabled_tests_and_op_overrides_and_preserve_errors() {
    let mut mcp = Mcp::full();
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
    let mut mcp = Mcp::start(&["--profile", "full", "--allow-tests"]);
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
    let mut mcp = Mcp::full();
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

#[test]
fn independent_entry_additions_can_share_an_mcp_base() {
    let mut mcp = Mcp::full();
    mcp.ok("open", json!({"source":"module app"}));
    for name in ["alpha", "beta", "guarded"] {
        let base = mcp.ok("begin", json!({"session":name}));
        assert_eq!(base["base_revision"], 0);
        mcp.ok(
            "add_fn",
            json!({"session":name,"code":format!("fn {name}() -> u64 {{ 42 }}")}),
        );
    }
    mcp.ok("commit", json!({"session":"alpha"}));
    let stale = mcp.call("commit", json!({"session":"guarded","expected_head":0}));
    assert_eq!(decode(&stale, false)["error"]["code"], "stale_head");
    let preview = mcp.ok("preview", json!({"session":"beta"}));
    assert_eq!(preview["head_revision"], 1);
    let committed=mcp.ok("commit",json!({"session":"beta","expected_head":1,"expected_digest":preview["digest"],"commit_id":"pair"}));
    assert_eq!(committed["revision"], 2);
    let head = mcp.ok("head", json!({}));
    assert_eq!(head["source"], preview["source"]);
    assert_eq!(head["digest"], committed["digest"]);
    let source = head["source"].as_str().unwrap();
    assert!(
        source.contains("fn alpha(")
            && source.contains("fn beta(")
            && !source.contains("fn guarded(")
    );
}
