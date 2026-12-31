//! Map native MCP calls to the same connection used by the sessions protocol.
use crate::ai::semantic::protocol::Sessions;
use crate::json;
use serde_json::{Value, json};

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
    let hex64 = json!({"type":"string","pattern":"^[0-9a-f]{64}$","maxLength":64});
    let uint64 = json!({"type":"integer","minimum":0,"maximum":u64::MAX});
    let commit_id = json!({"type":"string","pattern":"^[A-Za-z0-9._-]+$","maxLength":128});
    let draft = json!({"session":string});
    let observation = json!({"session":string,"name":string});
    let mut tools = Vec::new();
    let mut add = |op: &str, description: &str, properties: Value, required: &[&str]| {
        let mut schema = json!({"type":"object","properties":properties,
            "required":required,"additionalProperties":false});
        if op == "commit" {
            schema["dependentRequired"] = json!({
                "expected_digest":["expected_head"],
                "commit_id":["expected_head","expected_digest"]
            });
        }
        tools.push(json!({
            "name":format!("axiom_session_{op}"), "description":description,
            "inputSchema":schema
        }));
    };
    add(
        "open",
        "Initialize one in-memory workspace with source or entry and a map of relative .ax paths to text (files).",
        json!({"source":string,"entry":string,"files":{"type":"object","additionalProperties":string}}),
        &[],
    );
    add(
        "open_workspace",
        "Open a disk workspace with read-only dependencies.",
        json!({"root":string}),
        &["root"],
    );
    add(
        "flush",
        "Write the committed workspace back to disk.",
        json!({"expected_head":uint64}),
        &[],
    );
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
        json!({"since":uint64}),
        &["since"],
    );
    add(
        "history",
        "Read a page of published commits. Pass next_since as since for the next page.",
        json!({"since":uint64,"limit":{"type":"integer","minimum":1,"maximum":128}}),
        &[],
    );
    add(
        "receipt",
        "Look up the published revision and digest for a commit ID.",
        json!({"commit_id":commit_id}),
        &["commit_id"],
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
    add(
        "symbols",
        "List functions in the draft without pinning them.",
        draft.clone(),
        &["session"],
    );
    add(
        "symbol",
        "Read a draft function and pin its version for conflict detection.",
        observation.clone(),
        &["session", "name"],
    );
    add(
        "dependents",
        "Inspect a draft function's canonical name, identity, version and conservative direct and transitive callers.",
        observation.clone(),
        &["session", "name"],
    );
    add(
        "plan_rename",
        "Plan a local function rename without changing a clean draft. Review the declaration and caller bodies, apply with migrate_fn, then compare the preview digest.",
        json!({"session":string,"name":string,"new_name":string}),
        &["session", "name", "new_name"],
    );
    add(
        "plan_add_param",
        "On a clean draft, plan a rename with a fresh trailing u64 parameter and append default_value to direct calls. Review the plan before applying it with migrate_fn.",
        json!({"session":string,"name":string,"new_name":string,"param":string,"default_value":uint64}),
        &["session", "name", "new_name", "param", "default_value"],
    );
    add(
        "migrate_fn",
        "In a clean draft, replace a top-level function with a differently named declaration in the same module. Use symbol_id from dependents and supply caller body edits, or [] if none.",
        json!({"session":string,"name":string,"symbol_id":hex64,"code":string,
            "callers":{"type":"array","minItems":0,"items":{"type":"object",
                "properties":{"fn_name":string,"code":string},
                "required":["fn_name","code"],"additionalProperties":false}}}),
        &["session", "name", "symbol_id", "code", "callers"],
    );
    add(
        "restore_body",
        "Stage one function body from a trusted checkpoint older than the draft base. The function identity and signature must match.",
        json!({"session":string,"name":string,"checkpoint":{"type":"object"}}),
        &["session", "name", "checkpoint"],
    );
    add(
        "add_fn",
        "Append one entry function as the only edit. Independent add_fn drafts can replay over each other.",
        json!({"session":string,"code":string,"normalize":{"type":"boolean"}}),
        &["session", "code"],
    );
    add(
        "add_struct",
        "Append one struct to the entry module.",
        json!({"session":string,"code":string}),
        &["session", "code"],
    );
    let declarations = [
        "add_fn",
        "remove_fn",
        "add_test",
        "remove_test",
        "add_struct",
        "add_enum",
        "replace_struct",
        "replace_enum",
    ];
    let mut kinds = vec!["replace_body", "fill_hole"];
    kinds.extend(declarations);
    add(
        "patch",
        "Edit a function (fn_name), struct or enum (name), or test (test_name, optional path). Use code for bodies, hole fills and complete new declarations. Omit code for removal. Supply hole_id for fill_hole.",
        json!({"session":string,"fn_name":string,"test_name":string,"name":string,"path":string,
            "kind":{"type":"string","enum":kinds},"code":string,"hole_id":string,"normalize":{"type":"boolean"}}),
        &["session", "kind"],
    );
    let mut batch = json!({"session":string,"edits":{"type":"array","items":{"type":"object",
            "properties":{"fn_name":string,"test_name":string,"name":string,"path":string,
                "kind":{"type":"string","enum":declarations},"code":string},
            "additionalProperties":false}}});
    if allow_tests {
        add(
            "edit_and_verify",
            "Stage batch edits, normalize, check and run affected tests. Roll back on failure.",
            batch.clone(),
            &["session", "edits"],
        );
    }
    batch["normalize"] = json!({"type":"boolean"});
    add(
        "batch",
        "Stage body replacements (fn_name and code, no kind) or declaration additions and removals as in patch, checked together.",
        batch,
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
        add(
            "test",
            "Run trusted candidate tests in a fresh worker without publishing. Check success before commit.",
            draft.clone(),
            &["session"],
        );
    }
    add(
        "commit",
        "Publish the draft. A commit_id requires both expected_head and expected_digest from preview or test.",
        json!({"session":string,"expected_head":uint64,"commit_id":commit_id,
            "expected_digest":hex64}),
        &["session"],
    );
    add("abort", "Discard a private draft.", draft, &["session"]);
    tools
}
