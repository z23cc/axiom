#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

const GUIDE: &str = r#"module guide
/// Returns `x` <unchanged> & intact.
/// ```axiom
/// assert_eq(identity(42), 42);
/// ```
pub fn identity(x: u64) -> u64 uses { Io }
    requires { x > 0 }
    ensures |r| { r == x }
{ x }
priv fn hidden() -> u64 { 42 }
pub struct Rect { w: u64 }
impl Rect {
    pub fn width(self) -> u64 { self.w }
    priv fn internal(self) -> u64 { self.w }
}
"#;

fn doc_json(root: &Path, args: &[&str]) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.arg("doc").args(args).arg("--json");
    let (status, out, err) = process::run(command, root);
    assert!(
        status.success(),
        "doc {args:?} --json: {status}\n{err}\n{out}"
    );
    assert!(err.is_empty(), "doc {args:?} --json: {err}");
    assert!(!root.join("target/doc/index.html").exists());
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("doc {args:?} --json: {e}"))
}

fn symbols(index: &Value) -> &[Value] {
    assert_eq!(index["schema"], "axiom.doc.v1");
    assert_eq!(index["compiler_version"], env!("CARGO_PKG_VERSION"));
    index["symbols"].as_array().unwrap()
}

fn symbol<'a>(symbols: &'a [Value], path: &str) -> &'a Value {
    symbols
        .iter()
        .find(|s| s["path"] == path)
        .unwrap_or_else(|| panic!("missing {path}"))
}

#[test]
fn file_index_preserves_markdown_examples_and_function_metadata() {
    let root = temp::temp_folder();
    fs::write(root.join("main.ax"), GUIDE).unwrap();
    let index = doc_json(&root, &["main.ax"]);
    let f = symbol(symbols(&index), "guide::identity");
    assert_eq!(f["module"], "guide");
    assert_eq!(f["name"], "identity");
    assert_eq!(f["kind"], "fn");
    assert_eq!(f["visibility"], "public");
    assert_eq!(f["id"], "fn-guide-identity");
    assert_eq!(f["source"]["file"], "main.ax");
    assert_eq!(f["source"]["line"], 6);
    assert!(f["signature"]
        .as_str()
        .unwrap()
        .contains("identity(x: u64)"));
    let docs = f["docs"].as_str().unwrap();
    assert!(docs.contains("Returns `x` <unchanged> & intact."), "{docs}");
    assert!(docs.contains("```axiom"), "{docs}");
    let examples = f["examples"].as_array().unwrap();
    assert_eq!(examples.len(), 1);
    assert_eq!(examples[0]["language"], "axiom");
    assert_eq!(
        examples[0]["code"].as_str().unwrap().trim(),
        "assert_eq(identity(42), 42);"
    );

    let metadata = &f["metadata"];
    assert_eq!(
        metadata["parameters"],
        json!([{"name": "x", "ty": "u64", "mode": "value"}])
    );
    assert_eq!(metadata["returns"], "u64");
    assert_eq!(metadata["effects"], json!(["Io"]));
    assert_eq!(metadata["requires"], json!(["x > 0"]));
    assert_eq!(metadata["ensures"], json!(["|r| r == x"]));
}

#[test]
fn body_and_line_edits_preserve_the_symbol_id() {
    let root = temp::temp_folder();
    let file = root.join("main.ax");
    fs::write(&file, GUIDE).unwrap();
    let before = doc_json(&root, &["main.ax"]);
    let edited = GUIDE
        .replace("module guide\n", "module guide\n\n")
        .replace("{ x }", "{ let result = x; result }");
    fs::write(&file, edited).unwrap();
    let after = doc_json(&root, &["main.ax"]);
    let old = symbol(symbols(&before), "guide::identity");
    let new = symbol(symbols(&after), "guide::identity");
    assert_eq!(new["source"]["line"], 7);
    assert_eq!(new["id"], old["id"]);
}

#[test]
fn public_only_filters_private_functions_and_methods() {
    let root = temp::temp_folder();
    fs::write(root.join("main.ax"), GUIDE).unwrap();
    let all = doc_json(&root, &["main.ax"]);
    let public = doc_json(&root, &["main.ax", "--public-only"]);
    for path in ["guide::hidden", "guide::Rect.internal"] {
        assert_eq!(symbol(symbols(&all), path)["visibility"], "private");
        assert!(
            !symbols(&public).iter().any(|s| s["path"] == path),
            "{path}"
        );
    }
    let visible = symbols(&public);
    assert_eq!(symbol(visible, "guide::identity")["visibility"], "public");
    let method = symbol(visible, "guide::Rect.width");
    assert_eq!(method["kind"], "method");
    assert_eq!(method["name"], "width");
    assert_eq!(method["visibility"], "public");
}

#[test]
fn stdlib_search_and_show_return_the_same_public_symbol_as_the_index() {
    let root = temp::temp_folder();
    let index = doc_json(&root, &["--stdlib"]);
    let library = symbols(&index);
    assert!(library.iter().all(|s| s["visibility"] == "public"));
    let clamp = symbol(library, "std_math::clamp");
    assert_eq!(clamp["kind"], "fn");
    assert_eq!(clamp["name"], "clamp");
    assert_eq!(clamp["examples"][0]["language"], "axiom");

    let search = doc_json(&root, &["search", "clamp"]);
    assert_eq!(search["schema"], "axiom.doc.query.v1");
    let results = search["results"].as_array().unwrap();
    assert_eq!(symbol(results, "std_math::clamp"), clamp);
    assert!(!results.iter().any(|s| s["path"] == "std_math::min"));

    let show = doc_json(&root, &["show", "std_math::clamp"]);
    assert_eq!(show["schema"], "axiom.doc.query.v1");
    assert_eq!(show["results"], json!([clamp]));
}

#[test]
fn type_lookup_prefers_the_declaration_and_preserves_impl_ids() {
    let root = temp::temp_folder();
    let bytes = doc_json(&root, &["show", "std_bytes::Bytes"]);
    let ty = &bytes["results"][0];
    assert_eq!(ty["kind"], "struct");
    let id = ty["related"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .find(|id| id.contains("--new"))
        .unwrap();
    assert_eq!(doc_json(&root, &["show", id])["results"][0]["kind"], "impl");
}

#[test]
fn public_index_excludes_implementations_of_private_traits() {
    let root = temp::temp_folder();
    fs::write(root.join("main.ax"), "module guide\npub struct Rect { w:u64 }\npriv trait Hidden { fn width(self) -> u64; }\nimpl Hidden for Rect { fn width(self) -> u64 {self.w} }").unwrap();
    let public = doc_json(&root, &["main.ax", "--public-only"]);
    assert_eq!(symbols(&public).len(), 1);
    assert_eq!(symbols(&public)[0]["name"], "Rect");
    let full = doc_json(&root, &["main.ax"]);
    assert_eq!(
        symbol(symbols(&full), "guide::Rect.width")["visibility"],
        "private"
    );
}
