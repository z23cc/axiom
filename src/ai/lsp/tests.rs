use super::navigation::path_to_file_uri;
use super::*;
use crate::json::esc;

const SAMPLE: &str = r#"module lsp_demo

struct Point {
    x: u64,
    y: u64,
}

impl Point {
    fn sum(self, bias: u64) -> u64 {
        self.x + self.y + bias
    }
}

fn add_scaled(val: u64, scale: u64) -> u64 {
    let doubled: u64 = val * 2;
    // val in comment must not be renamed
    let msg: str = "val";
    doubled + scale
}

fn main() -> u64 {
    let p = Point { x: 3, y: 4 };
    add_scaled(p.sum(1), 5)
}
"#;

#[test]
fn lsp_capabilities_document_symbol_definition_signature_help_and_rename() {
    let mut st = LspState::default();
    let uri = "file:///demo.ax";

    let init = handle_lsp_message(
        &mut st,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    );
    assert_eq!(init.len(), 1);
    assert!(
        init[0].contains("\"definitionProvider\":true"),
        "{}",
        init[0]
    );
    assert!(
        init[0].contains("\"documentSymbolProvider\":true"),
        "{}",
        init[0]
    );
    assert!(init[0].contains("\"signatureHelpProvider\""), "{}", init[0]);
    assert!(init[0].contains("\"renameProvider\":true"), "{}", init[0]);

    let open = format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{},\"text\":{}}}}}}}",
        esc(uri),
        esc(SAMPLE)
    );
    let _ = handle_lsp_message(&mut st, &open);

    // 1. documentSymbol
    let syms = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"textDocument/documentSymbol\",\"params\":{{\"textDocument\":{{\"uri\":{}}}}}}}",
            esc(uri)
        ),
    );
    let sym_json = &syms[0];
    assert!(
        sym_json.contains("\"name\":\"Point\"")
            && sym_json.contains("\"name\":\"add_scaled\"")
            && sym_json.contains("\"name\":\"sum\"")
            && sym_json.contains("\"name\":\"main\""),
        "{sym_json}"
    );

    // 2. definition: `add_scaled` call at line 22 (0-based), col 6 -> jumps to fn add_scaled (line 13, 0-based)
    let def_fn = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"textDocument/definition\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":22,\"character\":6}}}}}}",
            esc(uri)
        ),
    );
    assert!(
        def_fn[0].contains("\"line\":13"),
        "expected fn add_scaled definition at 0-based line 13: {}",
        def_fn[0]
    );

    // 3. definition: local `doubled` use at line 17 -> jumps to let doubled at line 14
    let def_local = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"textDocument/definition\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":17,\"character\":6}}}}}}",
            esc(uri)
        ),
    );
    assert!(
        def_local[0].contains("\"line\":14"),
        "expected local `doubled` definition at 0-based line 14: {}",
        def_local[0]
    );

    // 4. signatureHelp: second argument of `add_scaled(p.sum(1), 5)` at line 22, character 26
    let sig = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"textDocument/signatureHelp\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":22,\"character\":26}}}}}}",
            esc(uri)
        ),
    );
    assert!(
        sig[0].contains("add_scaled")
            && sig[0].contains("scale: u64")
            && sig[0].contains("\"activeParameter\":1"),
        "{}",
        sig[0]
    );

    // 5. rename: local param `val` at line 13 -> edits ONLY lines 13 and 14 (NOT comment/string!)
    let ren = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"textDocument/rename\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":13,\"character\":15}},\"newName\":\"input\"}}}}",
            esc(uri)
        ),
    );
    assert!(
        ren[0].contains("\"line\":13")
            && ren[0].contains("\"line\":14")
            && !ren[0].contains("\"line\":15")
            && !ren[0].contains("\"line\":16")
            && ren[0].contains("\"newText\":\"input\""),
        "{}",
        ren[0]
    );

    // 6. rename rejects reserved keywords
    let bad_ren = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"textDocument/rename\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":13,\"character\":15}},\"newName\":\"while\"}}}}",
            esc(uri)
        ),
    );
    assert!(
        bad_ren[0].contains("\"error\"") && bad_ren[0].contains("-32602"),
        "{}",
        bad_ren[0]
    );

    // 7. textDocument/references (local `val` finds 2 refs, skips comment/string)
    let refs = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"textDocument/references\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":13,\"character\":15}},\"context\":{{\"includeDeclaration\":true}}}}}}",
            esc(uri)
        ),
    );
    assert!(
        refs[0].contains("\"line\":13")
            && refs[0].contains("\"line\":14")
            && !refs[0].contains("\"line\":15"),
        "{}",
        refs[0]
    );

    // 8. textDocument/completion after `p.` resolves Point fields (`x`, `y`) and impl method (`sum`)
    let comp = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"textDocument/completion\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":22,\"character\":17}}}}}}",
            esc(uri)
        ),
    );
    assert!(
        comp[0].contains("\"label\":\"sum\"")
            && comp[0].contains("\"label\":\"x\"")
            && comp[0].contains("\"label\":\"y\""),
        "{}",
        comp[0]
    );

    // 9. Cross-file workspace definition (`import helper;` -> jumps to helper.ax!)
    let dir = std::env::temp_dir().join(format!("axiom-lsp-ws-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let helper_path = dir.join("helper.ax");
    let main_path = dir.join("main.ax");
    std::fs::write(
        &helper_path,
        "module helper\npub fn magic(n: u64) -> u64 { n + 1 }\n",
    )
    .unwrap();
    let main_src = "module app\nimport helper;\nfn main() -> u64 { magic(41) }\n";
    std::fs::write(&main_path, main_src).unwrap();
    let main_uri = path_to_file_uri(&main_path);
    let helper_uri = path_to_file_uri(&helper_path);
    let _ = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{},\"text\":{}}}}}}}",
            esc(&main_uri),
            esc(main_src)
        ),
    );
    let ws_def = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"textDocument/definition\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":2,\"character\":21}}}}}}",
            esc(&main_uri)
        ),
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        ws_def[0].contains(&helper_uri) && ws_def[0].contains("\"line\":1"),
        "expected cross-file jump to helper.ax: {}",
        ws_def[0]
    );

    // 10. textDocument/inlayHint infers `: Point` on `let p = Point { x: 3, y: 4 };`
    let hints = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"textDocument/inlayHint\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":30,\"character\":0}}}}}}}}",
            esc(uri)
        ),
    );
    assert!(
        hints[0].contains("\": Point\""),
        "expected inferred `: Point` inlay hint: {}",
        hints[0]
    );

    // 11. textDocument/formatting returns canonical formatted TextEdit on messy source
    let messy_uri = "file:///messy.ax";
    let messy_src = "module m\nfn f(a:u64)->u64{a+1}\n";
    let _ = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{\"textDocument\":{{\"uri\":{},\"text\":{}}}}}}}",
            esc(messy_uri),
            esc(messy_src)
        ),
    );
    let fmt_edits = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":12,\"method\":\"textDocument/formatting\",\"params\":{{\"textDocument\":{{\"uri\":{}}}}}}}",
            esc(messy_uri)
        ),
    );
    assert!(
        fmt_edits[0].contains("fn f(a: u64) -> u64"),
        "expected canonical formatting edit: {}",
        fmt_edits[0]
    );

    // 12. workspace/symbol finds symbols across open documents by substring query
    let ws_syms = handle_lsp_message(
        &mut st,
        r#"{"jsonrpc":"2.0","id":13,"method":"workspace/symbol","params":{"query":"add_sc"}}"#,
    );
    assert!(
        ws_syms[0].contains("\"name\":\"add_scaled\"") && ws_syms[0].contains(uri),
        "expected workspace symbol match for `add_scaled`: {}",
        ws_syms[0]
    );

    // 13. callHierarchy: prepareCallHierarchy + incomingCalls + outgoingCalls across workspace
    assert!(init[0].contains("\"callHierarchyProvider\":true"));
    let prep = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":14,\"method\":\"textDocument/prepareCallHierarchy\",\"params\":{{\"textDocument\":{{\"uri\":{}}},\"position\":{{\"line\":13,\"character\":5}}}}}}",
            esc(uri)
        ),
    );
    assert!(
        prep[0].contains("\"name\":\"add_scaled\"") && prep[0].contains("\"kind\":12"),
        "expected prepareCallHierarchy item for `add_scaled`: {}",
        prep[0]
    );
    let inc = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":15,\"method\":\"callHierarchy/incomingCalls\",\"params\":{{\"item\":{{\"name\":\"add_scaled\",\"uri\":{}}}}}}}",
            esc(uri)
        ),
    );
    assert!(
        inc[0].contains("\"name\":\"main\""),
        "expected `main` as incoming caller of `add_scaled`: {}",
        inc[0]
    );
    let outg = handle_lsp_message(
        &mut st,
        &format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":16,\"method\":\"callHierarchy/outgoingCalls\",\"params\":{{\"item\":{{\"name\":\"main\",\"uri\":{}}}}}}}",
            esc(uri)
        ),
    );
    assert!(
        outg[0].contains("\"name\":\"add_scaled\""),
        "expected `add_scaled` as outgoing callee of `main`: {}",
        outg[0]
    );
}
