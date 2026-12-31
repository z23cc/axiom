use axiom::acp::{handle_mcp_message, McpState};
use serde_json::{json, Value};
use std::fs;

const ENTRY: &str = r#"module app
import prices;
fn total() -> u64 { prices::amount() }
test "approved" { assert_eq(total(), 12); }
"#;
const PRICES: &str = "module prices\npub fn amount() -> u64 { 12 }\n";

fn call(state: &mut McpState, name: &str, args: &Value) -> Value {
    let request = json!({
        "jsonrpc":"2.0", "id":1, "method":"tools/call",
        "params":{"name":name, "arguments":args}
    });
    let reply = handle_mcp_message(state, &request.to_string()).unwrap();
    let reply: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["id"], 1, "{reply}");
    reply
}

fn ok(state: &mut McpState, name: &str, args: &Value) -> Value {
    let reply = call(state, name, args);
    assert_eq!(reply["result"]["isError"], false, "{name} {args}: {reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn reject(state: &mut McpState, name: &str, args: Value) {
    let reply = call(state, name, &args);
    assert!(
        reply["error"]["code"] == -32602 || reply["result"]["isError"] == true,
        "{name} {args}: {reply}"
    );
}

fn draft() -> McpState {
    let mut state = McpState::default();
    ok(
        &mut state,
        "axiom_session_open",
        &json!({"entry":"main.ax","files":{"main.ax":ENTRY,"prices.ax":PRICES.replace("12","10")}}),
    );
    ok(&mut state, "axiom_session_begin", &json!({"session":"a"}));
    ok(
        &mut state,
        "axiom_session_patch",
        &json!({"session":"a","kind":"replace_body","fn_name":"prices::amount","code":"{ 12 }"}),
    );
    state
}

fn assert_linked_entry(state: &mut McpState, mut input: Value) {
    input["compact"] = json!(false);
    let check = ok(state, "axiom_check", &input);
    assert_eq!(check["status"], "OK", "{check}");
    assert!(
        check["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "prices__amount"),
        "{check}"
    );

    let tests = ok(state, "axiom_test", &input);
    assert_eq!(tests["passed"], 1, "{tests}");
    assert_eq!(tests["failed"], 0, "{tests}");

    input.as_object_mut().unwrap().remove("compact");
    let perf = ok(state, "axiom_perf_explain", &input);
    assert!(
        perf["functions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["fn"] == "prices__amount"),
        "{perf}"
    );

    input["symbol"] = json!("total");
    let slice = ok(state, "axiom_slice", &input);
    assert_eq!(slice["target"], "total");
    assert!(
        slice["included_symbols"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "prices__amount" && s["role"] == "callee_contract"),
        "{slice}"
    );
}

fn assert_prices_file(state: &mut McpState, mut input: Value) {
    let formatted = ok(state, "axiom_fmt", &input);
    let inline = ok(state, "axiom_fmt", &json!({"source":PRICES}));
    assert_eq!(
        formatted["formatted"],
        inline["formatted"].as_str().unwrap()
    );

    input["symbol"] = json!("amount");
    let slice = ok(state, "axiom_slice", &input);
    assert_eq!(slice["target"], "amount");
    let inline = ok(
        state,
        "axiom_slice",
        &json!({"source":PRICES,"symbol":"amount"}),
    );
    assert_eq!(
        slice["slice_source"],
        inline["slice_source"].as_str().unwrap()
    );
}

#[test]
fn session_defaults_to_entry_and_reads_uncommitted_imports() {
    let state = &mut draft();
    let head = ok(state, "axiom_session_head", &json!({}));
    assert_linked_entry(state, json!({"session":"a"}));
    assert_prices_file(state, json!({"session":"a","file_path":"prices.ax"}));
    assert_eq!(ok(state, "axiom_session_head", &json!({})), head);
}

fn navigate_draft_fee(tool: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("axiom.toml"),
        "[package]\nname = 'app'\nversion = '0.1.0'\n[dependencies]\n\
         prices = { path = '../prices' }\nbackup = { path = '../backup' }\n",
    )
    .unwrap();
    let entry = "module app
import prices as p;
import backup as b;
fn primary() -> u64 { p::fee() }
fn secondary() -> u64 { b::fee() }
fn main() -> u64 { primary() + secondary() }
";
    fs::write(app.join("src/main.ax"), entry).unwrap();
    for (package, module) in [("prices", "rates"), ("backup", "backup")] {
        let dep = dir.path().join(package);
        fs::create_dir_all(dep.join("src")).unwrap();
        fs::write(
            dep.join("axiom.toml"),
            format!("[package]\nname = '{package}'\nversion = '1.0.0'\n"),
        )
        .unwrap();
        fs::write(
            dep.join("src/lib.ax"),
            format!("module {module}\npub fn fee() -> u64 {{ 1 }}\n"),
        )
        .unwrap();
    }
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_axiom"))
        .args(["pkg", "resolve"])
        .arg(&app)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    let state = &mut McpState::default();
    ok(state, "axiom_session_open_workspace", &json!({"root":app}));
    ok(state, "axiom_session_begin", &json!({"session":"a"}));
    let col = entry.lines().nth(3).unwrap().find("fee").unwrap() + 1;
    ok(state, tool, &json!({"session":"a","line":4,"col":col}))
}

#[test]
fn draft_definition_follows_the_package_alias_to_the_declared_module() {
    let def = navigate_draft_fee("axiom_definition");
    assert_eq!(def["found"], true, "{def}");
    assert_eq!(
        def["location"]["uri"], "file:///%3Cdependencies%3E/rates.ax",
        "{def}"
    );
}

#[test]
fn draft_references_exclude_the_other_packages_fee() {
    let refs = navigate_draft_fee("axiom_references");
    let locations = refs["references"].as_array().unwrap();
    assert_eq!(locations.len(), 2, "{refs}");
    // MCP input is one-based, but the returned LSP ranges are zero-based.
    for (uri, line) in [
        ("file:///src/main.ax", 3),
        ("file:///%3Cdependencies%3E/rates.ax", 1),
    ] {
        assert!(
            locations
                .iter()
                .any(|loc| loc["uri"] == uri && loc["range"]["start"]["line"] == line),
            "{refs}"
        );
    }
}

#[test]
fn workspace_paths_resolve_imports_relative_to_the_selected_file() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("main.ax"), ENTRY).unwrap();
    fs::write(src.join("prices.ax"), PRICES).unwrap();
    let state = &mut McpState::default();
    assert_linked_entry(
        state,
        json!({"workspace_root":root.path(),"file_path":"src/main.ax"}),
    );
    assert_prices_file(
        state,
        json!({"workspace_root":root.path(),"file_path":"src/prices.ax"}),
    );
}

#[test]
fn inputs_require_one_source_and_a_session_or_root_for_paths() {
    let state = &mut draft();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("prices.ax"), PRICES).unwrap();
    for args in [
        json!({}),
        json!({"source":PRICES,"session":"a"}),
        json!({"source":PRICES,"workspace_root":root,"file_path":"prices.ax"}),
        json!({"source":PRICES,"file_path":"prices.ax"}),
        json!({"session":"a","workspace_root":root,"file_path":"prices.ax"}),
        json!({"workspace_root":root}),
        json!({"file_path":"prices.ax"}),
        json!({"session":"missing"}),
        json!({"session":"a","file_path":"missing.ax"}),
    ] {
        reject(state, "axiom_check", args.clone());
        reject(state, "axiom_fmt", args);
    }
}

#[test]
fn file_paths_cannot_escape_the_input_root() {
    let state = &mut draft();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    fs::create_dir(&root).unwrap();
    let inside = root.join("prices.ax");
    fs::write(&inside, PRICES).unwrap();
    reject(
        state,
        "axiom_check",
        json!({"workspace_root":root,"file_path":inside}),
    );
    let outside = dir.path().join("prices.ax");
    fs::write(&outside, PRICES).unwrap();
    for path in [json!("../prices.ax"), json!(outside)] {
        reject(state, "axiom_fmt", json!({"session":"a","file_path":path}));
        reject(
            state,
            "axiom_check",
            json!({"workspace_root":root,"file_path":path}),
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, root.join("alias.ax")).unwrap();
        reject(
            state,
            "axiom_fmt",
            json!({"workspace_root":root,"file_path":"alias.ax"}),
        );
    }
}

#[test]
fn check_focus_resolves_the_same_function_across_symbols_proofs_and_rechecks() {
    let source = "module m
fn f() -> u64 ensures |r| { r == 1 } { 1 }
fn g() -> u64 ensures |r| { r == 2 } { 2 }";
    let mut state = McpState::default();
    let mut check = |focus: &str| {
        ok(
            &mut state,
            "axiom_check",
            &json!({"source":source,"compact":false,"focus_symbols":[focus]}),
        )
    };
    let bare = check("f");
    let hash = bare["symbols"][0]["hash"].as_str().unwrap();
    assert!(hash.starts_with('#') && hash.len() > 1, "{bare}");
    let symbol = format!("m.f{hash}");
    let groups = ["symbols", "tier1_verifications", "proof_rechecks"];
    for (focus, report) in [
        ("f", &bare),
        ("m.f", &check("m.f")),
        (symbol.as_str(), &check(&symbol)),
    ] {
        for group in groups {
            assert_eq!(
                report[group].as_array().unwrap().len(),
                1,
                "{focus}: {report}"
            );
        }
        assert_eq!(report["symbols"][0]["name"], "f");
        assert_eq!(report["symbols"][0]["hash"], hash);
        assert_eq!(report["tier1_verifications"][0]["symbol"], symbol);
        assert_eq!(report["tier1_verifications"][0]["status"], "PROVEN");
        assert_eq!(report["proof_rechecks"][0]["fn"], "f");
        assert_eq!(report["proof_rechecks"][0]["result"], "AGREES");
    }

    let mut wrong_hash = symbol.clone();
    let last = wrong_hash.pop().unwrap();
    wrong_hash.push(if last == '0' { '1' } else { '0' });
    for focus in ["other.f".to_owned(), format!("other.f{hash}"), wrong_hash] {
        let report = check(&focus);
        for group in groups {
            assert_eq!(report[group], json!([]), "{focus}: {report}");
        }
    }
}
