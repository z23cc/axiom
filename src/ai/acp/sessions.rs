//! Map native MCP calls to the same connection used by the sessions protocol.
use crate::ai::semantic::protocol::Sessions;
use crate::json;
use serde_json::{json, Value};

pub(super) fn call(sessions: &mut Sessions, op: &str, args: &json::Value) -> String {
    // The MCP dispatcher has already checked the tool name and argument keys.
    let mut request = match args {
        json::Value::Null => json!({}),
        _ => match serde_json::from_str(&args.to_string()) {
            Ok(value) => value,
            Err(err) => return super::tool_result(Err(err.to_string())),
        },
    };
    request["op"] = json!(op);
    let reply = sessions.handle(&request);
    let failed = reply["ok"] != true || reply["success"] == false;
    json!({"content":[{"type":"text","text":reply.to_string()}],"isError":failed}).to_string()
}

pub(super) fn tools(allow_tests: bool) -> Vec<Value> {
    let string = json!({"type":"string"});
    let revision = json!({"type":"integer","minimum":0});
    let draft = json!({"session":string});
    let observation = json!({"session":string,"name":string});
    let mut tools = Vec::new();
    let mut add = |op: &str, description: &str, properties: Value, required: &[&str]| {
        tools.push(json!({
            "name":format!("axiom_session_{op}"), "description":description,
            "inputSchema":{"type":"object","properties":properties,
                "required":required,"additionalProperties":false}
        }));
    };
    add("open", "Initialize one in-memory workspace with source or entry and a map of relative .ax paths to text (files).",
        json!({"source":string,"entry":string,"files":{"type":"object","additionalProperties":string}}), &[]);
    add(
        "checkpoint",
        "Export the committed workspace and versions for restore.",
        json!({}),
        &[],
    );
    add(
        "restore",
        "Initialize an unopened workspace from a checkpoint.",
        json!({"checkpoint":{"type":"object"}}),
        &["checkpoint"],
    );
    add(
        "head",
        "Read committed files, revision and digest, optionally with a function version.",
        json!({"name":string}),
        &[],
    );
    add(
        "changes",
        "List published changes since a revision.",
        json!({"since":revision}),
        &["since"],
    );
    add(
        "begin",
        "Start a named private draft at the current head.",
        draft.clone(),
        &["session"],
    );
    add(
        "read",
        "Read a private draft with staged edits.",
        draft.clone(),
        &["session"],
    );
    let declarations = ["add_fn", "remove_fn", "add_test", "remove_test"];
    let mut kinds = vec!["replace_body", "fill_hole"];
    kinds.extend(declarations);
    add(
        "patch",
        "Edit a function (fn_name) or test (test_name, optional path). Use code for bodies, hole fills and complete new declarations. Omit code for removal. Supply hole_id for fill_hole.",
        json!({"session":string,"fn_name":string,"test_name":string,"path":string,
            "kind":{"type":"string","enum":kinds},"code":string,"hole_id":string}),
        &["session", "kind"],
    );
    add(
        "batch",
        "Stage body replacements (fn_name and code, no kind) or declaration additions and removals as in patch, checked together.",
        json!({"session":string,"edits":{"type":"array","items":{"type":"object",
            "properties":{"fn_name":string,"test_name":string,"path":string,
                "kind":{"type":"string","enum":declarations},"code":string},
            "additionalProperties":false}}}),
        &["session", "edits"],
    );
    add(
        "observe",
        "Pin a function version for conflict detection.",
        observation.clone(),
        &["session", "name"],
    );
    add(
        "observe_transitive",
        "Pin a function and its transitive dependencies for conflict detection.",
        observation,
        &["session", "name"],
    );
    add(
        "rebase",
        "Replay the draft on the current head without publishing.",
        draft.clone(),
        &["session"],
    );
    add(
        "impact",
        "Inspect conservative draft callers and proof changes against the private base.",
        draft.clone(),
        &["session"],
    );
    add(
        "preview",
        "Check the candidate and return its digest and head_revision without publishing.",
        draft.clone(),
        &["session"],
    );
    if allow_tests {
        add("test", "Run trusted candidate tests in a fresh worker without publishing. Check success before commit.", draft.clone(), &["session"]);
    }
    add("commit", "Publish the draft. Guard with head_revision and digest from preview or test as expected_head and expected_digest.",
        json!({"session":string,"expected_head":revision,"expected_digest":string}), &["session"]);
    add("abort", "Discard a private draft.", draft, &["session"]);
    tools
}
