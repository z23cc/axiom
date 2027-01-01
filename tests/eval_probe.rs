//! Unison-inspired hash-cached pure expression eval & `//>` watch probes across CLI, MCP, daemon, and LSP.

use axiom::ai::acp::{McpState, handle_mcp_message};
use axiom::ai::lsp::{LspState, handle_lsp_message};
use axiom::daemon::AxiomDaemonEngine;
use std::fs;
use std::process::Command;

#[test]
fn cli_eval_caches_pure_expressions_respects_alpha_rename_and_rejects_effects() {
    let root = crate::temp::temp_folder();
    let file = root.join("calc.ax");
    let src_v1 = r#"module calc
struct Pair { a: u64, b: u64 }
fn add(x: u64, y: u64) -> u64 {
    let s = x + y;
    s
}
fn make_pair(n: u64) -> Pair { new Pair { a: n, b: n + 1 } }
fn noisy(x: u64) -> u64 uses { Console } { Console.print("hi"); x }
//> add(19, 23)
//> make_pair(4)
"#;
    fs::write(&file, src_v1).unwrap();
    let bin = env!("CARGO_BIN_EXE_axiom");

    // 1. Cold CLI `axiom eval` on pure scalar expression -> cache miss, writes `.axiom/eval_cache.tsv`.
    let out1 = Command::new(bin)
        .args(["eval", file.to_str().unwrap(), "add(19, 23)", "--json"])
        .output()
        .unwrap();
    assert!(out1.status.success(), "{out1:?}");
    let j1: serde_json::Value = serde_json::from_slice(&out1.stdout).unwrap();
    assert_eq!(j1["ok"], true);
    assert_eq!(j1["value"], "42");
    assert_eq!(j1["cached"], false);

    // 2. Warm CLI `axiom eval` -> instant cache hit (`cached: true`, `engine: "cache"`).
    let out2 = Command::new(bin)
        .args(["eval", file.to_str().unwrap(), "add(19, 23)", "--json"])
        .output()
        .unwrap();
    assert!(out2.status.success(), "{out2:?}");
    let j2: serde_json::Value = serde_json::from_slice(&out2.stdout).unwrap();
    assert_eq!(j2["value"], "42");
    assert_eq!(j2["cached"], true);
    assert_eq!(j2["engine"], "cache");
    assert_eq!(j1["hash"], j2["hash"]);

    // 3. α-renaming `add` parameters/locals + adding an unrelated function STILL hits eval cache!
    let src_alpha = src_v1
        .replace(
            "fn add(x: u64, y: u64) -> u64 {\n    let s = x + y;\n    s\n}",
            "fn add(lhs: u64, rhs: u64) -> u64 {\n    let sum = lhs + rhs;\n    sum\n}\nfn unused() -> u64 { 999 }",
        );
    fs::write(&file, &src_alpha).unwrap();
    let out3 = Command::new(bin)
        .args(["eval", file.to_str().unwrap(), "add(19, 23)", "--json"])
        .output()
        .unwrap();
    assert!(out3.status.success(), "{out3:?}");
    let j3: serde_json::Value = serde_json::from_slice(&out3.stdout).unwrap();
    assert_eq!(j3["value"], "42");
    assert_eq!(j3["cached"], true, "α-rename must hit eval cache: {j3}");

    // 4. Editing `add`'s body invalidates ONLY affected probes and recomputes!
    let src_edit = src_alpha.replace("lhs + rhs", "lhs + rhs + 10");
    fs::write(&file, &src_edit).unwrap();
    let out4 = Command::new(bin)
        .args(["eval", file.to_str().unwrap(), "add(19, 23)", "--json"])
        .output()
        .unwrap();
    assert!(out4.status.success(), "{out4:?}");
    let j4: serde_json::Value = serde_json::from_slice(&out4.stdout).unwrap();
    assert_eq!(j4["value"], "52");
    assert_eq!(j4["cached"], false);
    assert_ne!(j4["hash"], j1["hash"]);

    // 5. Watch mode (`--watch`) evaluates all `//>` comments (scalar + struct!) with caching!
    let w1 = Command::new(bin)
        .args(["eval", file.to_str().unwrap(), "--watch", "--json"])
        .output()
        .unwrap();
    assert!(w1.status.success(), "{w1:?}");
    let jw1: serde_json::Value = serde_json::from_slice(&w1.stdout).unwrap();
    assert_eq!(jw1["ok"], true, "{jw1}");
    assert_eq!(jw1["probes"].as_array().unwrap().len(), 2);
    // `add(19, 23)` was already cached by step 4!
    assert_eq!(jw1["probes"][0]["value"], "52");
    assert_eq!(jw1["probes"][0]["cached"], true);
    assert_eq!(jw1["probes"][1]["cached"], false);

    let w2 = Command::new(bin)
        .args(["eval", file.to_str().unwrap(), "--watch", "--json"])
        .output()
        .unwrap();
    assert!(w2.status.success(), "{w2:?}");
    let jw2: serde_json::Value = serde_json::from_slice(&w2.stdout).unwrap();
    assert_eq!(jw2["probes"][0]["cached"], true);
    assert_eq!(jw2["probes"][1]["cached"], true);

    // 6. Effectful expression (`noisy(1)`) MUST be rejected!
    let bad = Command::new(bin)
        .args(["eval", file.to_str().unwrap(), "noisy(1)", "--json"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2), "{bad:?}");
    let jbad: serde_json::Value = serde_json::from_slice(&bad.stdout).unwrap();
    assert_eq!(jbad["ok"], false);
    assert!(
        jbad["error"]
            .as_str()
            .unwrap()
            .contains("IMPURE_WATCH_EXPRESSION"),
        "{jbad}"
    );
}

#[test]
fn mcp_daemon_and_lsp_inlay_hints_support_cached_pure_eval_and_watch_probes() {
    let src = r#"module probe_mod
fn sq(n: u64) -> u64 { n * n }
//> sq(9)
"#;

    // 1. MCP `axiom_eval` (cold miss -> warm hit + watch mode).
    let mut mcp = McpState::default();
    let req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "axiom_eval",
            "arguments": { "source": src, "expr": "sq(9)" }
        }
    });
    let r1: serde_json::Value =
        serde_json::from_str(&handle_mcp_message(&mut mcp, &req.to_string()).unwrap()).unwrap();
    let p1: serde_json::Value =
        serde_json::from_str(r1["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(p1["value"], "81");
    assert_eq!(p1["cached"], false);

    let r2: serde_json::Value =
        serde_json::from_str(&handle_mcp_message(&mut mcp, &req.to_string()).unwrap()).unwrap();
    let p2: serde_json::Value =
        serde_json::from_str(r2["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(p2["value"], "81");
    assert_eq!(p2["cached"], true);

    // 2. Daemon `{"cmd":"eval"}` (cold miss -> warm hit).
    let mut daemon = AxiomDaemonEngine::new();
    let dreq = serde_json::json!({
        "cmd": "eval",
        "source": src,
        "expr": "sq(7)"
    })
    .to_string();
    let (d1, _) = daemon.handle_request_line(&dreq);
    let dj1: serde_json::Value = serde_json::from_str(&d1).unwrap();
    assert_eq!(dj1["value"], "49");
    assert_eq!(dj1["cached"], false);
    let (d2, _) = daemon.handle_request_line(&dreq);
    let dj2: serde_json::Value = serde_json::from_str(&d2).unwrap();
    assert_eq!(dj2["value"], "49");
    assert_eq!(dj2["cached"], true);

    // 3. LSP `textDocument/inlayHint` evaluates `//> sq(9)` -> ` => 81 : u64`!
    let mut lsp = LspState::default();
    let uri = "file:///watch_probe_test.ax";
    let open = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": {
                "uri": uri,
                "languageId": "axiom",
                "version": 1,
                "text": src
            }
        }
    });
    let _ = handle_lsp_message(&mut lsp, &open.to_string());
    let hints_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "textDocument/inlayHint",
        "params": {
            "textDocument": { "uri": uri },
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": 10, "character": 0 }
            }
        }
    });
    let hints_resp = handle_lsp_message(&mut lsp, &hints_req.to_string()).join("\n");
    assert!(
        hints_resp.contains("=> 81 : u64"),
        "expected LSP watch inlay hint in: {hints_resp}"
    );
}
