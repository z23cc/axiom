use axiom::lsp::{LspState, handle_lsp_message};
use serde_json::{Value, json};

const MAIN: &str = "file:///doc_lsp/main.ax";

fn open(state: &mut LspState, uri: &str, text: &str) {
    let msg = json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {
            "uri": uri, "languageId": "axiom", "version": 1, "text": text
        }}
    });
    handle_lsp_message(state, &msg.to_string());
}

fn change_main(state: &mut LspState, text: &str) {
    let msg = json!({
        "jsonrpc": "2.0", "method": "textDocument/didChange",
        "params": {
            "textDocument": {"uri": MAIN, "version": 2},
            "contentChanges": [{"text": text}]
        }
    });
    handle_lsp_message(state, &msg.to_string());
}

fn request(state: &mut LspState, method: &str, line: usize, character: usize) -> Value {
    let msg = json!({
        "jsonrpc": "2.0", "id": 1, "method": method,
        "params": {
            "textDocument": {"uri": MAIN},
            "position": {"line": line, "character": character}
        }
    });
    let replies = handle_lsp_message(state, &msg.to_string());
    assert_eq!(replies.len(), 1, "{replies:?}");
    let reply: Value = serde_json::from_str(&replies[0]).unwrap();
    reply
        .get("result")
        .unwrap_or_else(|| panic!("{reply}"))
        .clone()
}

#[test]
fn hover_refreshes_prose_after_a_doc_only_edit() {
    let mut state = LspState::default();
    let source = "module main\n/// Returns the original score.\npub fn score() -> u64 { 1 }\n";
    open(&mut state, MAIN, source);
    let hover = |state: &mut LspState| {
        let result = request(state, "textDocument/hover", 2, 8);
        assert_eq!(result["contents"]["kind"], "markdown", "{result}");
        result["contents"]["value"].as_str().unwrap().to_owned()
    };
    let before = hover(&mut state);
    assert!(before.contains("Returns the original score."), "{before}");

    change_main(&mut state, &source.replace("original", "modified"));
    let after = hover(&mut state);
    assert!(after.contains("Returns the modified score."), "{after}");
    assert!(!after.contains("Returns the original score."), "{after}");
}

#[test]
fn doc_definitions_follow_imports_and_require_qualification_for_ambiguous_names() {
    let mut state = LspState::default();
    let beta = "file:///doc_lsp/beta.ax";
    open(
        &mut state,
        "file:///doc_lsp/alpha.ax",
        "module alpha\npub fn score() -> u64 { 1 }\n",
    );
    open(
        &mut state,
        beta,
        "module beta\npub fn score() -> u64 { 2 }\n",
    );
    let source = "module main
import beta;
/// See score.
/// See beta::score.
fn main() -> u64 { 0 }
";
    open(&mut state, MAIN, source);
    let target = json!({
        "uri": beta,
        "range": {
            "start": {"line": 1, "character": 7},
            "end": {"line": 1, "character": 12}
        }
    });
    let definition = "textDocument/definition";
    assert_eq!(request(&mut state, definition, 2, 9), target);

    change_main(
        &mut state,
        &source.replace("import beta;", "import beta;\nimport alpha;"),
    );
    assert_eq!(request(&mut state, definition, 3, 9), Value::Null);
    assert_eq!(request(&mut state, definition, 4, 15), target);
    let hover = request(&mut state, "textDocument/hover", 4, 9);
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("beta::score")
    );
    assert_eq!(request(&mut state, "textDocument/hover", 3, 9), Value::Null);
}

fn name_location(uri: &str, line: usize, column: usize, name: &str) -> Value {
    json!({
        "uri": uri,
        "range": {
            "start": {"line": line, "character": column},
            "end": {"line": line, "character": column + name.encode_utf16().count()}
        }
    })
}

#[test]
fn hover_uses_the_requested_buffer_when_two_uris_share_a_path() {
    let mut state = LspState::default();
    open(
        &mut state,
        MAIN,
        "module main\n/// Returns the current score.\npub fn score() -> u64 { 1 }\n",
    );
    open(
        &mut state,
        "file://localhost/doc_lsp/main.ax",
        "module main\n",
    );

    let hover = request(&mut state, "textDocument/hover", 2, 8);
    let prose = hover["contents"]["value"].as_str().unwrap();
    assert!(prose.contains("Returns the current score."), "{hover}");
}

#[test]
fn doc_method_hover_and_definition_use_the_named_receiver() {
    let mut state = LspState::default();
    let shapes = "file:///doc_lsp/shapes.ax";
    open(
        &mut state,
        shapes,
        "module shapes
pub struct B { w: u64 }
impl B {
    /// Width of the second shape.
    pub fn width(self) -> u64 { self.w }
}
pub struct A { w: u64 }
impl A {
    /// Width of the first shape.
    pub fn width(self) -> u64 { self.w }
}
",
    );
    open(
        &mut state,
        MAIN,
        "module main\nimport shapes;\n/// See shapes::A.width.\nfn main() -> u64 { 0 }\n",
    );

    let hover = request(&mut state, "textDocument/hover", 2, 20);
    let prose = hover["contents"]["value"].as_str().unwrap();
    assert!(prose.contains("Width of the first shape."), "{hover}");
    assert!(!prose.contains("Width of the second shape."), "{hover}");
    assert_eq!(
        request(&mut state, "textDocument/definition", 2, 20),
        name_location(shapes, 9, 11, "width")
    );
}

#[test]
fn doc_definition_finds_a_local_symbol_despite_a_missing_import() {
    let mut state = LspState::default();
    open(
        &mut state,
        MAIN,
        "module main
import missing_dependency;
pub fn score() -> u64 { 1 }
/// See main::score.
fn main() -> u64 { 0 }
",
    );

    assert_eq!(
        request(&mut state, "textDocument/definition", 3, 15),
        name_location(MAIN, 2, 7, "score")
    );
}

#[test]
fn doc_definition_prefers_an_import_alias_over_a_transitive_module_name() {
    let mut state = LspState::default();
    let beta = "file:///doc_lsp/beta.ax";
    open(
        &mut state,
        "file:///doc_lsp/alpha.ax",
        "module alpha\npub fn score() -> u64 { 1 }\n",
    );
    open(
        &mut state,
        beta,
        "module beta\nimport alpha;\npub fn score() -> u64 { 2 }\n",
    );
    open(
        &mut state,
        MAIN,
        "module main\nimport beta as alpha;\n/// See alpha::score.\nfn main() -> u64 { 0 }\n",
    );

    assert_eq!(
        request(&mut state, "textDocument/definition", 2, 16),
        name_location(beta, 2, 7, "score")
    );
}
