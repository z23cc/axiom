use super::navigation::path_to_file_uri;
use super::*;
use crate::json::esc;
use serde_json::{Value as Json, json};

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
    let p = new Point { x: 3, y: 4 };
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

    // 10. textDocument/inlayHint infers `: Point` on `let p = new Point { x: 3, y: 4 };`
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
            let file = root.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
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
        self.published(message)
    }

    fn close(&mut self, uri: &str) -> BTreeMap<String, Vec<String>> {
        self.published(
            json!({"jsonrpc":"2.0", "method":"textDocument/didClose", "params":{
            "textDocument":{"uri":uri}}}),
        )
    }

    fn published(&mut self, message: Json) -> BTreeMap<String, Vec<String>> {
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

/// Renames the name after the first `@` in the first of `files`, with `open` as the folders of the
/// workspace. Returns the files after it and `files` with `new` at each `@`, or the refusal.
fn rename_marked(
    folder: &str,
    open: &[&str],
    files: &[(&str, &str)],
    new: &str,
) -> Result<(Vec<String>, Vec<String>), String> {
    let before: Vec<_> = files
        .iter()
        .map(|(f, t)| (*f, t.replace('@', "")))
        .collect();
    let before: Vec<_> = before.iter().map(|(f, t)| (*f, t.as_str())).collect();
    let folder = Folder::new(folder, &before);
    let root = folder.0.canonicalize().unwrap();
    let uris = files.iter().map(|(f, _)| path_to_file_uri(&root.join(f)));
    let uris: Vec<String> = uris.collect();
    let shown: Vec<_> = uris
        .iter()
        .zip(&before)
        .map(|(u, f)| (&u[..], f.1))
        .collect();
    let open = open
        .iter()
        .map(|f| json!({"uri": path_to_file_uri(&root.join(f))}));
    let params = json!({"workspaceFolders": open.collect::<Vec<_>>()});
    let mut editor = Editor::default();
    editor.send(json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":params}));
    editor.show(shown[0].0, shown[0].1);
    let at = files[0].1.find('@').unwrap();
    let old = names::name_at(shown[0].1, at).unwrap();
    let after = editor
        .rename(&shown, &shown[0].1[at..], new)
        .map_err(|e| e.replace(&format!("{}/", root.display()), ""))?;
    let marked = format!("@{old}");
    let expected = files.iter().map(|(_, text)| text.replace(&marked, new));
    Ok((after, expected.collect()))
}

#[test]
fn definition_and_rename_count_columns_in_utf16() {
    let uri = "file:///columns.ax";
    let program = |s: &str, a: &str| {
        format!(
            "module m\nfn main() -> u64 {{ let s = \"{s}\"; let {a} = 5; let b = 7; {a} * 10 + b }}\n"
        )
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
fn main() -> u64 { let x = 5; let p = new P { x }; let q = new P { x }; p.x + q.x + x }",
            "x = 5",
            "total",
            "module m
struct P { x: u64 }
fn main() -> u64 { let total = 5; let p = new P { x: total }; let q = new P { x: total }; p.x + q.x + total }",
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
pub(crate) struct Item { n: u64 }
pub(crate) fn make(n: u64) -> Item { new Item { n } }
pub(crate) fn some(n: u64) -> Option<Item> { Some(make(n)) }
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
            "module m\nstruct P { n: u64 }\nimpl P { fn get(self) -> u64 { self.n } }\nfn main() -> u64 { let p = new P { n: 1 }; p.get() }",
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
fn rename_refuses_a_name_that_another_module_uses() {
    let foo = "module b\npub fn @foo(x: u64) -> u64 { x + 100 }\npub fn other(x: u64) -> u64 { x }";
    let mut wrong = Vec::new();
    for (files, new, message) in [
        (
            &[
                (
                    "main.ax",
                    "module main\nimport a;\nfn main() -> u64 { let @foo = 1; foo + foo(5) }",
                ),
                (
                    "a.ax",
                    "module a\npub fn foo(x: u64) -> u64 { x + 100 }\npub fn count(x: u64) -> u64 { x * 999 }",
                ),
            ][..],
            "count",
            "a module here defines 'count'",
        ),
        (
            &[
                (
                    "main.ax",
                    "module main\nimport a;\nfn main() -> u64 { let @n = 1; n + foo(5) }",
                ),
                (
                    "a.ax",
                    "module a\npub fn foo(x: u64) -> u64 { x }\npub fn count(x: u64) -> u64 { x * 999 }",
                ),
            ],
            "count",
            "a module here defines 'count'",
        ),
        (
            &[(
                "main.ax",
                "module main
fn double(x: u64) -> u64 { x * 2 }
fn inc(x: u64) -> u64 { x + 1 }
fn both(f: fn(u64) -> u64, @g: fn(u64) -> u64, x: u64) -> u64 { f(x) * 100 + g(x) }
fn main() -> u64 { both(inc, double, 5) }",
            )],
            "inc",
            "a module here defines 'inc'",
        ),
        (
            &[
                ("b.ax", "module b\npub fn @bar(x: u64) -> u64 { x * 2 }"),
                ("a.ax", "module a\npub fn foo(x: u64) -> u64 { x + 1 }"),
                (
                    "main.ax",
                    "module main\nimport a;\nimport b;\nfn main() -> u64 { foo(5) }",
                ),
            ],
            "foo",
            "'foo' is already used in 'a.ax'",
        ),
        (
            &[
                ("b.ax", foo),
                ("d.ax", "module d\npub fn bar(x: u64) -> u64 { x + 1 }"),
                (
                    "main.ax",
                    "module main\nimport b;\nimport d;\nfn main() -> u64 { bar(other(1)) }",
                ),
            ],
            "bar",
            "'bar' is already used in 'd.ax'",
        ),
        (
            &[
                ("b.ax", foo),
                (
                    "d.ax",
                    "module d\nextern fn labs(x: i64) -> i64 uses { Ffi };\npub fn mag(x: u64) -> u64 { x }",
                ),
                (
                    "main.ax",
                    "module main\nimport b;\nimport d;\nfn main() -> u64 { mag(8) }",
                ),
            ],
            "labs",
            "'labs' is already used in 'd.ax'",
        ),
        (
            &[
                (
                    "util.ax",
                    "module util\npub fn @size(x: u64) -> u64 { x + 100 }",
                ),
                (
                    "main.ax",
                    "module main
import util;
fn main() -> u64 { let size = size(1); size(size) }
fn draft() -> u64 { todo_later() }",
                ),
            ],
            "extent",
            "it is not clear what each 'size' means in 'main.ax'",
        ),
        (
            &[(
                "main.ax",
                "module main
fn @foo(x: u64) -> u64 { x }
fn main() -> u64 { foo(1) }
fn draft() -> u64 { todo_later() }",
            )],
            "assert_eq",
            "the program would be wrong after it: function 'assert_eq' has the name of a built-in function",
        ),
        (
            &[
                (
                    "lib.ax",
                    "module lib
pub(crate) fn both(f: fn(u64) -> u64, @g: fn(u64) -> u64, x: u64) -> u64 { f(x) * 100 + g(x) }",
                ),
                (
                    "main.ax",
                    "module main
import lib;
fn double(x: u64) -> u64 { x * 2 }
fn inc(x: u64) -> u64 { x + 1 }
fn main() -> u64 { both(inc, double, 5) }",
                ),
            ],
            "inc",
            "a module here defines 'inc'",
        ),
        (
            &[
                (
                    "lib0.ax",
                    "module lib0\npub fn total(@scale: u64) -> u64 { scale(scale) + 1 }",
                ),
                (
                    "main.ax",
                    "module main
import lib0;
fn scale(x: u64) -> u64 { x * 10 }
fn main() -> u64 { total(4) }",
                ),
            ],
            "size",
            "it is not clear what each 'scale' means here",
        ),
        (
            &[
                (
                    "net/mod.ax",
                    "module network\npub fn @foo(x: u64) -> u64 { x + 100 }",
                ),
                (
                    "main.ax",
                    "module main
import net;
fn main() -> u64 { foo(1) }
fn todo() -> u64 { 1 + }",
                ),
            ],
            "bar",
            "cannot tell what 'foo' means in other files: ",
        ),
        (
            &[(
                "main.ax",
                "module main
type Aa = Bb;
type Bb = Aa;
enum Wrap<T> { Item { v: T }, Empty }
struct @Item { x: u64 }
fn mk() -> Wrap<Item> { new Wrap<Item>.Item { v: new Item { x: 4 } } }
fn main() -> u64 { let w = mk(); 1 }",
            )],
            "Thing",
            "the types in 'main.ax' have no end",
        ),
    ] {
        let found = rename_marked("refused", &[""], files, new);
        if !matches!(&found, Err(e) if e.starts_with(message)) {
            wrong.push((message, found));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn rename_changes_the_symbol_in_every_file_and_no_other_of_its_name() {
    let conn = "module conn\npub enum Door { Open { v: u64 }, Closed { v: u64 } }";
    let mut wrong = Vec::new();
    for (open, files, new) in [
        (
            &[""][..],
            &[
                (
                    "lib.ax",
                    "module lib\nimport conn;\npub fn id<@Open>(d: Door<Open>, tag: @Open) -> Door<Open> { d }",
                ),
                ("conn.ax", conn),
            ][..],
            "Closed",
        ),
        (
            &[""],
            &[
                ("types.ax", "module types\npub struct @Open { id: u64 }"),
                ("conn.ax", conn),
                (
                    "main.ax",
                    "module main
import conn;
import types;
fn f(d: Door<Open>) -> u64 { let o = new @Open { id: 41 }; o.id }
fn main() -> u64 { 1 }",
                ),
            ],
            "Opened",
        ),
        (
            &[""],
            &[
                (
                    "api.ax",
                    "module api
import pay;
pub(crate) struct @Settled { x: u64 }
pub(crate) fn same(p: Payment<Settled>) -> Payment<Settled> { p }
pub(crate) fn mk() -> u64 { let s = new @Settled { x: 1 }; s.x }",
                ),
                (
                    "pay.ax",
                    "module pay
pub(crate) enum Payment { Pending { id: u64 }, Settled { id: u64 } }
pub(crate) fn paid(n: u64) -> Payment<Settled> { new Payment.Settled { id: n } }",
                ),
                (
                    "main.ax",
                    "module main
import pay;
import api;
fn main() -> u64 { let p = same(paid(3)); mk() }",
                ),
            ],
            "Done",
        ),
        (
            &[""],
            &[
                (
                    "main.ax",
                    "module main\nimport a;\nfn wrap<@T>(x: @T) -> u64 { T() }\nfn main() -> u64 { wrap(1) }",
                ),
                ("a.ax", "module a\npub fn T() -> u64 { 42 }"),
            ],
            "Elem",
        ),
        (
            &[""],
            &[
                (
                    "app.ax",
                    "module app\nfn @calc(x: u64) -> u64 { x + 1 }\nfn main() -> u64 { @calc(1) }",
                ),
                ("wip.ax", "// TODO calculate later\nfn broken("),
            ],
            "compute",
        ),
        (
            &["app"],
            &[
                (
                    "app/main.ax",
                    "module main\nimport mylib::math;\nfn main() -> u64 { @foo(1) }",
                ),
                ("app/axiom.toml", "[dependencies]\nmylib = \"../lib\""),
                (
                    "lib/math.ax",
                    "module math\npub fn @foo(x: u64) -> u64 { x + 100 }",
                ),
                (
                    "lib/other.ax",
                    "module other\nimport math;\nfn main() -> u64 { @foo(5) }",
                ),
            ],
            "bar",
        ),
        (
            &["lib", "app"],
            &[
                (
                    "lib/math.ax",
                    "module math\npub fn @foo(x: u64) -> u64 { x + 100 }",
                ),
                (
                    "app/main.ax",
                    "module main\nimport mylib::math;\nfn main() -> u64 { @foo(1) }",
                ),
                ("app/axiom.toml", "[dependencies]\nmylib = \"../lib\""),
                (
                    "lib/other.ax",
                    "module other\nimport math;\nfn main() -> u64 { @foo(5) }",
                ),
            ],
            "bar",
        ),
        (
            &[""],
            &[(
                "main.ax",
                "module main
enum Wrap<T> { Item { v: T }, Empty }
struct @Item { x: u64 }
fn mk() -> Wrap<@Item> { new Wrap<@Item>.Item { v: new @Item { x: 4 } } }
fn main() -> u64 { let w = mk(); 1 }",
            )],
            "Thing",
        ),
        (
            &[""],
            &[
                (
                    "lib.ax",
                    "module lib
pub(crate) struct @Item { x: u64 }
pub(crate) struct Boxed<T> { v: T }
pub(crate) fn mk() -> Boxed<@Item> { new Boxed<@Item> { v: new @Item { x: 4 } } }",
                ),
                ("door.ax", "module door\npub enum Boxed { Item }"),
                (
                    "main.ax",
                    "module main
import lib;
import door;
fn unbox(b: lib::Boxed<lib::@Item>) -> u64 { b.v.x }
fn main() -> u64 { let d = door::Boxed.Item; unbox(lib::mk()) }",
                ),
            ],
            "Thing",
        ),
        (
            &[""],
            &[
                (
                    "foo.ax",
                    "module foo\npub fn @foo() -> u64 { 1 }\npub fn two() -> u64 { foo::@foo() + @foo() }",
                ),
                (
                    "main.ax",
                    "module main\nimport foo;\nfn main() -> u64 { foo::@foo() + @foo() + foo::two() }",
                ),
            ],
            "bar",
        ),
        (
            &[""],
            &[
                (
                    "main.ax",
                    "module main\nimport foo;\nfn main() -> u64 { foo::@foo() }",
                ),
                ("foo.ax", "module foo\npub fn @foo() -> u64 { 1 }"),
            ],
            "bar",
        ),
        (
            &[],
            &[
                (
                    "src/math.ax",
                    "module math\npub fn @foo(x: u64) -> u64 { x + 100 }",
                ),
                (
                    "main.ax",
                    "module main\nimport src::math;\nfn main() -> u64 { @foo(1) }",
                ),
            ],
            "bar",
        ),
        (
            &[],
            &[
                (
                    "sub/math.ax",
                    "module math\npub fn @foo(x: u64) -> u64 { x + 100 }",
                ),
                ("sub/axiom.toml", "[package]\nname = \"sub\""),
                (
                    "main.ax",
                    "module main\nimport sub::math;\nfn main() -> u64 { @foo(1) }",
                ),
                ("axiom.toml", "[package]\nname = \"outer\""),
            ],
            "bar",
        ),
    ] {
        match rename_marked("renamed", open, files, new) {
            Ok((after, expected)) if after == expected => {}
            found => wrong.push((files[0].0, new, found)),
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_rename_leaves_every_program_right_that_has_another_symbol_of_the_name() {
    let library = |f: &str, t: &str| {
        format!(
            "module lib
pub table {t} {{ v: u64 }}
pub(crate) fn {f}(x: u64) -> u64 uses {{ {t} }} {{ let k = {t}.insert(x); {t}[k].v }}
pub(crate) fn sum() -> u64 uses {{ {t} }} {{ let f = 1; let g = |x| x + f; {t}.sum(v) + g(0) }}"
        )
    };
    let direct = |own: &str, f: &str, t: &str| {
        format!(
            "module main
import lib;
import two;
fn {own}(x: u64) -> u64 {{ x }}
table T {{ w: u64 }}
fn key(k: Key<lib::{t}>) -> u64 uses {{ lib::{t} }} {{ lib::{t}[k].v }}
fn main() -> u64 uses {{ lib::{t}, T }} {{ let k = T.insert(1); lib::{f}(2) + {own}(3) + two::f(4) + T[k].w }}"
        )
    };
    let between = |f: &str, t: &str| {
        format!(
            "module between
import lib as l;
pub(crate) fn g() -> u64 uses {{ {t} }} {{ {f}(1) + l::{f}(2) + l::{t}.sum(v) }}"
        )
    };
    let two = "module two\npub fn f(x: u64) -> u64 { x + 9 }";
    let indirect = "module app
import between;
import two;
fn main() -> u64 { f(1) + two::f(2) }";
    let mut wrong = Vec::new();
    for (file, old, [own, f, t]) in [
        ("lib.ax", "@f", ["f", "@f", "T"]),
        ("lib.ax", "@T", ["f", "f", "@T"]),
        ("main.ax", "@f", ["@f", "f", "T"]),
        ("between.ax", "@f", ["f", "@f", "T"]),
    ] {
        let mut files = [
            ("lib.ax", library(f, t)),
            ("main.ax", direct(own, f, t)),
            ("between.ax", between(f, t)),
            ("two.ax", two.to_owned()),
            ("app.ax", indirect.to_owned()),
        ];
        files.sort_by_key(|(name, _)| *name != file);
        let files: Vec<_> = files.iter().map(|(f, t)| (*f, &t[..])).collect();
        let new = if old == "@T" { "Renamed" } else { "renamed" };
        let found = rename_marked("same-name", &[""], &files, new);
        let right = matches!(&found, Ok((after, expected)) if after == expected);
        let after = found.clone().map_or(Vec::new(), |(after, _)| after);
        let after: Vec<_> = files
            .iter()
            .zip(&after)
            .map(|(f, t)| (f.0, &t[..]))
            .collect();
        let folder = Folder::new("same-name-after", &after);
        for (name, _) in &after {
            let program = crate::workspace::load_workspace(&folder.0.join(name)).unwrap();
            let errors = crate::check::check_module(&program.merged).diagnostics;
            if !errors.is_empty() {
                wrong.push((file, old, format!("{name}: {errors:?}")));
            }
        }
        if !right {
            wrong.push((file, old, format!("{found:#?}")));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn definition_and_references_go_to_the_module_that_a_name_means() {
    let lib = "module lib\npub fn f(x: u64) -> u64 { x }\npub fn g() -> u64 { f(1) }";
    let main = "module main
import lib;
import foo;
fn f(x: u64) -> u64 { x + 1 }
fn main() -> u64 { f(2) + lib::f(3) + lib::g() + foo::foo() }";
    let app = "module app
import lib;
import two;
fn main() -> u64 { f(4) + two::h(5) }
fn local(f: u64) -> u64 { f + 6 }";
    let two = "module two\nfn f(x: u64) -> u64 { x + 2 }\npub fn h(x: u64) -> u64 { f(x) }";
    let files = [
        ("lib.ax", lib),
        ("main.ax", main),
        ("app.ax", app),
        ("two.ax", two),
        ("foo.ax", "module foo\npub fn foo() -> u64 { 1 }"),
    ];
    let folder = Folder::new("definitions", &files);
    let root = folder.0.canonicalize().unwrap();
    let mut editor = Editor::default();
    let params = json!({"workspaceFolders": [{"uri": path_to_file_uri(&root)}]});
    editor.send(json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":params}));
    for (file, text) in files {
        editor.show(&path_to_file_uri(&root.join(file)), text);
    }
    let place = |file: &str, needle: &str, skip: usize| {
        let (_, text) = files.iter().find(|(name, _)| *name == file).unwrap();
        let at = u16_place(text, needle);
        let column = at["character"].as_u64().unwrap() + skip as u64;
        (
            file.to_owned(),
            json!({"line": at["line"], "character": column}),
        )
    };
    let of_lib = [
        place("lib.ax", "f(x: u64)", 0),
        place("lib.ax", "f(1)", 0),
        place("main.ax", "lib::f(3)", 5),
        place("app.ax", "f(4)", 0),
    ];
    let of_main = [
        place("main.ax", "f(x: u64)", 0),
        place("main.ax", "f(2)", 0),
    ];
    let of_two = [
        place("two.ax", "f(x: u64)", 0),
        place("two.ax", "f(x) }", 0),
    ];
    let of_foo = [
        place("foo.ax", "foo() ->", 0),
        place("main.ax", "foo::foo()", 5),
    ];
    let mut wrong = Vec::new();
    for same in [&of_lib[..], &of_main, &of_two, &of_foo] {
        for (file, at) in same {
            let uri = path_to_file_uri(&root.join(file));
            let mut found = |method| {
                let result = editor.ask(method, &uri, at.clone(), "")["result"].take();
                let all = result.as_array().cloned().unwrap_or(vec![result]);
                let mut all: Vec<_> = (all.iter())
                    .map(|l| {
                        let uri = l["uri"].as_str().unwrap_or_default();
                        let (_, file) = uri.rsplit_once('/').unwrap_or_default();
                        (file.to_owned(), l["range"]["start"].clone())
                    })
                    .collect();
                all.sort_by_key(|(file, at)| (file.clone(), at.to_string()));
                all
            };
            let mut expected = same.to_vec();
            expected.sort_by_key(|(file, at)| (file.clone(), at.to_string()));
            let found = (found("definition"), found("references"));
            if found != (vec![same[0].clone()], expected) {
                wrong.push((file, at, found));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn self_is_the_parameter_of_its_own_method() {
    let text = "module m
struct Point { x: u64 }
impl Point {
    fn get(self) -> u64 { self.x }
    fn two(self) -> u64 { self.x * 2 }
}";
    let uri = "file:///self.ax";
    let mut editor = Editor::default();
    editor.show(uri, text);
    let mut starts = |method, needle| {
        let result = editor.ask(method, uri, u16_place(text, needle), "")["result"].take();
        let all = result.as_array().cloned().unwrap_or(vec![result]);
        let starts = all.iter().map(|l| l["range"]["start"].clone());
        starts.collect::<Vec<_>>()
    };
    let bound = u16_place(text, "self) -> u64 { self.x * 2");
    let used = u16_place(text, "self.x * 2");
    assert_eq!(
        (
            starts("definition", "self.x * 2"),
            starts("references", "self.x * 2")
        ),
        (vec![bound.clone()], vec![bound, used])
    );
}

#[test]
fn diagnostics_are_those_of_the_program_with_its_imports() {
    let lib = "module lib
pub(crate) fn helper(x: u64) -> u64 requires { x < 10 } ensures |r| { r == x + 1 } { x + 1 }";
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
fn an_error_that_can_be_in_two_files_is_at_the_import() {
    let lib = "module lib
struct Circle { r: u64 }
impl Circle {
    fn new(r: u64) -> Circle {
        let bad: u64 = \"oops\";
        new Circle { r }
    }
}";
    let main = "module main
import lib;
struct Square { w: u64 }
impl Square { fn new(w: u64) -> Square {
        let fine: u64 = w * 2 + 1;
        new Square { w: fine }
    }
}";
    let folder = Folder::new("two-files", &[("lib.ax", lib), ("main.ax", main)]);
    let root = folder.0.canonicalize().unwrap();
    let root = root.display();
    let uri = folder.uri("main.ax");
    let shown = Editor::default().show(&uri, main).remove(&uri).unwrap();
    let start = format!("1: {root}/lib.ax or {root}/main.ax:5:9: [TYPE_MISMATCH] ");
    assert!(
        shown.len() == 1 && shown[0].starts_with(&start),
        "{shown:?}"
    );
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

#[test]
fn an_unsaved_document_that_an_import_finds_first_updates_the_importer() {
    let main = "module main\nimport util;\nfn main() -> u64 { f() }";
    let files = [
        ("axiom.toml", "[package]\nname = \"demo\""),
        ("util.ax", "module util\npub fn f() -> u64 { 1 }"),
        ("src/main.ax", main),
    ];
    let folder = Folder::new("shadow", &files);
    let (main_uri, util_uri) = (folder.uri("src/main.ax"), folder.uri("src/util.ax"));
    let mut editor = Editor::default();
    let opened = editor.show(&main_uri, main).remove(&main_uri);
    let shadowed = editor.show(&util_uri, "module util\npub fn g() -> u64 { 2 }");
    let shadowed = shadowed.get(&main_uri).cloned().unwrap_or_default();
    let closed = editor.close(&util_uri).remove(&main_uri);
    assert!(
        shadowed
            .iter()
            .any(|e| e.contains("undefined function 'f'")),
        "{shadowed:?}"
    );
    assert_eq!((opened, closed), (Some(vec![]), Some(vec![])));
}

#[test]
fn embedded_library_completions_and_reserved_names() {
    use super::intellisense::{build_completions, is_reserved_or_builtin};
    for (prefix, expected) in [
        ("Bytes.", "from_str"),
        ("b.", "push"),
        ("Json.", "parse"),
        ("j.", "get_u64"),
        ("Http.", "parse_method"),
        ("KvStore.", "set"),
        ("ne", "new"),
        ("By", "Bytes"),
        ("Js", "Json"),
    ] {
        let src = format!(
            "module m\nfn f() -> u64 {{\nlet b = Bytes.from_str(\"x\");\nlet j = Json.parse(\"{{}}\");\n{prefix}\n0\n}}"
        );
        let at = src.find(&format!("\n{prefix}\n")).unwrap() + 1 + prefix.len();
        let items = build_completions(&LspState::default(), "file:///m.ax", &src, at);
        assert!(
            items
                .iter()
                .any(|i| i.contains(&format!("\"label\":\"{expected}\""))),
            "{prefix} {items:?}"
        );
        assert!(
            !items
                .iter()
                .any(|i| i.contains("\"label\":\"__") || i.contains("\"label\":\"drop\""))
        );
    }
    assert!(is_reserved_or_builtin("Bytes"));
    assert!(is_reserved_or_builtin("Json"));
}

#[test]
fn constructors_cannot_be_rename_targets() {
    for name in ["Some", "None", "Ok", "Err"] {
        assert!(super::intellisense::is_reserved_or_builtin(name));
        let src = "module m\nfn f(@x: u64) -> Option<u64> { Some(@x) }";
        assert!(rename_marked("reserved", &[], &[("m.ax", src)], name).is_err());
    }
}

#[test]
fn references_in_interpolations_skip_braces_inside_strings_and_comments() {
    let src = r#"module m
fn f(n: u64) -> str { f"{\"}\".len() + n} {1 /* } n */ + n}" }"#;
    let refs = names::uses(src, "n", None).unwrap();
    assert_eq!(refs.len(), 3);
    assert!(
        refs.iter()
            .all(|r| r.meaning == Some(names::Meaning::Local(refs[0].start)))
    );
}

#[test]
fn contextual_keywords_do_not_participate_in_local_renames() {
    for (before, new) in [
        (
            "module m\nstruct P { x: u64 }\nfn @new() -> u64 { 42 }\nfn main() -> u64 { new P { x: @new() }.x }",
            "fresh",
        ),
        (
            "module m\nstruct P { x: u64 }\nfn f(@new: u64) -> u64 { new P { x: @new }.x }",
            "count",
        ),
        (
            "module m\nstruct P { x: u64 }\nfn f(@new: u64) -> str { f\"{new P { x: @new }.x}\" }",
            "count",
        ),
        (
            "module m\nfn f(@as: u64, x: Option<u64>) -> u64 { match x { Some(s) => s, None => @as } }",
            "fallback",
        ),
    ] {
        let (after, expected) = rename_marked("contextual", &[], &[("m.ax", before)], new).unwrap();
        assert_eq!(after, expected);
    }
}

#[test]
fn constructor_prefix_has_no_function_definition_or_references() {
    let uri = "file:///constructor.ax";
    let src = "module m\nstruct P { x: u64 }\nfn new() -> u64 { 42 }\nfn main() -> u64 { new P { x: new() }.x }";
    let mut editor = Editor::default();
    editor.show(uri, src);
    let prefix = src.find("new P").unwrap();
    assert!(build_definition(&editor.0, uri, src, prefix).is_none());
    assert!(build_references(&editor.0, uri, src, prefix, true).is_empty());
    let function = src.find("new()").unwrap();
    assert_eq!(
        build_references(&editor.0, uri, src, function, true).len(),
        2
    );
}

#[test]
fn vector_signature_labels_use_source_types() {
    let src = "module m\nfn rows(v: Vec<u64>) -> Vec<Vec<u64>> { [v] }\nfn f() { rows([1]); }";
    let help = build_signature_help(src, src.rfind("rows(").unwrap() + 5).unwrap();
    assert!(help.contains("v: Vec<u64>"), "{help}");
    assert!(!help.contains("v: Vec\""), "{help}");
    let module = crate::parser::parse_module(src).unwrap();
    let crate::ast::Item::Fn(f) = &module.items[0] else {
        panic!()
    };
    let item = super::hierarchy::format_call_hierarchy_item("file:///m.ax", src, f);
    assert!(
        item.contains("rows(v: Vec<u64>) -> Vec<Vec<u64>>"),
        "{item}"
    );
}
