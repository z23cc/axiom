use super::navigation::path_to_file_uri;
use super::*;
use crate::json::esc;
use serde_json::{json, Value as Json};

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

fn u16_place(text: &str, needle: &str) -> Json {
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("no '{needle}' in {text}"));
    let before = &text[..at];
    let line = before.rsplit('\n').next().unwrap();
    json!({"line": before.matches('\n').count(), "character": line.encode_utf16().count()})
}

fn u16_offset(text: &str, place: &Json) -> usize {
    let line = place["line"].as_u64().unwrap() as usize;
    let column = place["character"].as_u64().unwrap() as usize;
    let start: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
    let mut units = 0;
    let rest = text[start..].char_indices();
    let mut rest = rest.skip_while(|(_, c)| {
        let before = units < column;
        units += c.len_utf16();
        before
    });
    rest.next().map_or(text.len(), |(at, _)| start + at)
}

fn edited(text: &str, edits: &Json) -> String {
    let mut edits: Vec<(usize, usize, &str)> = edits
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let at = |end| u16_offset(text, &e["range"][end]);
            (at("start"), at("end"), e["newText"].as_str().unwrap())
        })
        .collect();
    edits.sort();
    let mut text = text.to_owned();
    for (start, end, new) in edits.into_iter().rev() {
        text.replace_range(start..end, new);
    }
    text
}

struct Folder(std::path::PathBuf);

impl Folder {
    fn new(name: &str, files: &[(&str, &str)]) -> Folder {
        let root = std::env::temp_dir().join(format!("axiom-lsp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for (file, text) in files {
            std::fs::write(root.join(file), text).unwrap();
        }
        Folder(root)
    }

    fn uri(&self, file: &str) -> String {
        path_to_file_uri(&self.0.join(file))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct Editor(LspState);

impl Editor {
    fn send(&mut self, message: Json) -> Vec<Json> {
        let replies = handle_lsp_message(&mut self.0, &message.to_string());
        let replies = replies.iter().map(|r| serde_json::from_str(r).unwrap());
        replies.collect()
    }

    /// Opens or changes `uri`. Returns the diagnostics that come back, as `line: message`.
    fn show(&mut self, uri: &str, text: &str) -> BTreeMap<String, Vec<String>> {
        let message = if self.0.docs.contains_key(uri) {
            json!({"jsonrpc":"2.0", "method":"textDocument/didChange", "params":{
                "textDocument":{"uri":uri, "version":2}, "contentChanges":[{"text":text}]}})
        } else {
            json!({"jsonrpc":"2.0", "method":"textDocument/didOpen", "params":{
                "textDocument":{"uri":uri, "languageId":"axiom", "version":1, "text":text}}})
        };
        let published = self.send(message).into_iter().map(|m| {
            let params = &m["params"];
            let all = params["diagnostics"].as_array().unwrap().iter();
            let all = all.map(|d| {
                let line = &d["range"]["start"]["line"];
                format!("{line}: {}", d["message"].as_str().unwrap())
            });
            (params["uri"].as_str().unwrap().to_owned(), all.collect())
        });
        published.collect()
    }

    fn ask(&mut self, method: &str, uri: &str, place: Json, new_name: &str) -> Json {
        let params = json!({"textDocument":{"uri":uri}, "position":place, "newName":new_name});
        let method = format!("textDocument/{method}");
        self.send(json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params}))
            .remove(0)
    }

    /// The new text of each file in `files` after a rename of the name at `needle` in the first
    /// one, or the message of the refusal.
    fn rename(
        &mut self,
        files: &[(&str, &str)],
        needle: &str,
        new: &str,
    ) -> Result<Vec<String>, String> {
        let (uri, text) = files[0];
        let reply = self.ask("rename", uri, u16_place(text, needle), new);
        if let Some(message) = reply["error"]["message"].as_str() {
            return Err(message.to_owned());
        }
        let changes = reply["result"]["changes"].as_object().ok_or("no edit")?;
        for uri in changes.keys() {
            assert!(files.iter().any(|(file, _)| file == uri), "{uri}");
        }
        let texts = files.iter().map(|(uri, text)| match changes.get(*uri) {
            Some(edits) => edited(text, edits),
            None => (*text).to_owned(),
        });
        Ok(texts.collect())
    }
}

#[test]
fn definition_and_rename_count_columns_in_utf16() {
    let uri = "file:///columns.ax";
    let program = |s: &str, a: &str| {
        format!("module m\nfn main() -> u64 {{ let s = \"{s}\"; let {a} = 5; let b = 7; {a} * 10 + b }}\n")
    };
    let mut found = Vec::new();
    let mut expected = Vec::new();
    for s in ["ab", "é", "中文", "😀"] {
        let text = program(s, "a");
        let mut editor = Editor::default();
        editor.show(uri, &text);
        for (used, defined) in [("a * 10", "a = 5"), ("b }", "b = 7")] {
            let reply = editor.ask("definition", uri, u16_place(&text, used), "");
            found.push((s, reply["result"]["range"]["start"].clone()));
            expected.push((s, u16_place(&text, defined)));
        }
        let renamed = editor.rename(&[(uri, &text)], "a * 10", "total");
        found.push((s, json!(renamed.unwrap_or_else(|e| vec![e]))));
        expected.push((s, json!([program(s, "total")])));
    }
    assert_eq!(found, expected);
}

#[test]
fn rename_changes_each_use_of_the_symbol_and_nothing_else() {
    let mut found = Vec::new();
    let mut expected = Vec::new();
    for (before, needle, new, after) in [
        (
            "module m
struct P { x: u64 }
fn main() -> u64 { let x = 5; let p = P { x }; let q = P { x: x }; p.x + q.x + x }",
            "x = 5",
            "total",
            "module m
struct P { x: u64 }
fn main() -> u64 { let total = 5; let p = P { x: total }; let q = P { x: total }; p.x + q.x + total }",
        ),
        (
            "module m
fn main() -> u64 { let abc = 5; let s = f\"abc {abc}!\"; s.len() + abc }",
            "abc = 5",
            "total",
            "module m
fn main() -> u64 { let total = 5; let s = f\"abc {total}!\"; s.len() + total }",
        ),
        (
            "module m
fn main() -> u64 { let a = 1; let b = if a == 1 { let a = 2; a } else { a }; a + b }",
            "a = 1",
            "total",
            "module m
fn main() -> u64 { let total = 1; let b = if total == 1 { let a = 2; a } else { total }; total + b }",
        ),
    ] {
        let mut editor = Editor::default();
        let uri = "file:///rename.ax";
        let problems = editor.show(uri, before);
        assert!(problems[uri].is_empty(), "{problems:?}");
        found.push(editor.rename(&[(uri, before)], needle, new));
        expected.push(Ok(vec![after.to_owned()]));
    }
    assert_eq!(found, expected);
}

#[test]
fn rename_changes_the_files_that_use_the_symbol() {
    let lib = "module lib
pub struct Item { n: u64 }
pub fn make(n: u64) -> Item { Item { n: n } }
pub fn some(n: u64) -> Option<Item> { Some(make(n)) }
";
    let main = "module main
import lib;
fn count(item: Option<Item>) -> u64 { match item { Some(i) => i.n, None => 0 } }
fn main() -> u64 { let make = 1; count(some(2)) + lib::make(3).n + make }
";
    let folder = Folder::new("rename", &[("lib.ax", lib), ("main.ax", main)]);
    let (lib_uri, main_uri) = (folder.uri("lib.ax"), folder.uri("main.ax"));
    let files = [(lib_uri.as_str(), lib), (main_uri.as_str(), main)];
    let mut editor = Editor::default();
    editor.show(&lib_uri, lib);
    let types = editor.rename(&files, "Item {", "Entry");
    let functions = editor.rename(&files, "make(n: u64)", "build");
    let all = |text: &str| text.replace("Item", "Entry");
    let calls = |text: &str| text.replace("make(", "build(");
    assert_eq!(
        (types, functions),
        (
            Ok(vec![all(lib), all(main)]),
            Ok(vec![calls(lib), calls(main)])
        )
    );
}

#[test]
fn rename_refuses_a_name_that_it_cannot_change_alone() {
    let mut found = Vec::new();
    let mut expected = Vec::new();
    for (text, needle, new, message) in [
        (
            "module m\nfn main() -> u64 { let a = 1; let b = 2; a * 10 + b }",
            "a = 1",
            "b",
            "'b' is already used here",
        ),
        (
            "module m\nfn one() -> u64 { 1 }\nfn two() -> u64 { 2 }\nfn main() -> u64 { one() * 10 + two() }",
            "one() ->",
            "two",
            "'two' is already used in '/refused.ax'",
        ),
        (
            "module m\nstruct P { n: u64 }\nimpl P { fn get(self) -> u64 { self.n } }\nfn main() -> u64 { let p = P { n: 1 }; p.get() }",
            "get(self)",
            "value",
            "'get' is a method, and only variables, functions, types and other symbols of a module can be renamed",
        ),
        (
            "module m\nimport std_math;\nfn main() -> i64 { std_math::max(1, 2) }",
            "max(1",
            "largest",
            "'max' belongs to the standard library",
        ),
    ] {
        let mut editor = Editor::default();
        let uri = "file:///refused.ax";
        editor.show(uri, text);
        found.push(editor.rename(&[(uri, text)], needle, new));
        expected.push(Err(message.to_owned()));
    }
    assert_eq!(found, expected);
}

#[test]
fn diagnostics_are_those_of_the_program_with_its_imports() {
    let lib = "module lib
pub fn helper(x: u64) -> u64 requires { x < 10 } ensures |r| { r == x + 1 } { x + 1 }";
    let folder = Folder::new("imports", &[("lib.ax", lib)]);
    let uri = folder.uri("main.ax");
    let mut wrong = Vec::new();
    for (text, expected) in [
        (
            "module main\nimport lib;\nimport std_math;\nfn main() -> i64 { let n = lib::helper(3); std_math::max(1, 2) }",
            None,
        ),
        (
            "module main\nimport no_such_module;\nfn main() -> u64 { 1 }",
            Some("1: module 'main' imports 'no_such_module'"),
        ),
        (
            "module main\nimport lib;\n\nfn main() -> u64 ensures |r| { r == 99 } { helper(3) }",
            Some("3: Z3 ProofFailed for `main`"),
        ),
        (
            "module main\n\nfn f(x: f64) -> f64 requires { x == x } ensures |r| { r == x % 2.0 } { x % 2.0 }",
            Some("2: Z3 found no proof for `f`"),
        ),
    ] {
        let shown = Editor::default().show(&uri, text).remove(&uri).unwrap();
        let right = match expected {
            None => shown.is_empty(),
            Some(start) => shown.len() == 1 && shown[0].starts_with(start),
        };
        if !right {
            wrong.push((text, expected, shown));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_change_of_an_open_document_updates_the_documents_that_import_it() {
    let lib = "module lib\npub fn helper(x: u64) -> u64 { x }";
    let without = "module lib\npub fn other(x: u64) -> u64 { x }";
    let main = "module main\nimport lib;\nfn main() -> u64 { lib::helper(3) }";
    let folder = Folder::new("dependents", &[("lib.ax", without)]);
    let (lib_uri, main_uri) = (folder.uri("lib.ax"), folder.uri("main.ax"));
    let mut editor = Editor::default();
    editor.show(&lib_uri, lib);
    let mut errors_of_main = |uri: &str, text: &str| {
        let shown = editor.show(uri, text).remove(&main_uri);
        shown.map_or("nothing published".into(), |all| all.join("\n"))
    };
    let opened = errors_of_main(&main_uri, main);
    let broken = errors_of_main(&lib_uri, without);
    let repaired = errors_of_main(&lib_uri, lib);
    let undefined = "undefined function 'lib::helper'";
    assert!(
        opened.is_empty() && broken.contains(undefined) && repaired.is_empty(),
        "opened: {opened}\nbroken: {broken}\nrepaired: {repaired}"
    );
}
