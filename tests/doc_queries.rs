#[path = "support/process.rs"]
mod process;
#[allow(dead_code)]
#[path = "support/temp.rs"]
mod temp;

use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

const IDENTITY: &str = r#"module guide
/// Keep "café" unchanged.
/// ```axiom
/// assert_eq(identity(7), 8);
/// ```
pub fn identity(x: u64) -> u64
    requires { x > 0 }
    ensures |r| { r == x }
{ x }
"#;

const SHAPES: &str = r#"module shapes
pub struct Rect { w: u64 }
impl Rect { pub fn width(self) -> u64 { self.w } }
pub struct Square { side: u64 }
impl Square { pub fn width(self) -> u64 { self.side } }
"#;

fn project(source: &str) -> temp::TempPath {
    let root = temp::temp_folder();
    fs::write(root.join("main.ax"), source).unwrap();
    root
}

fn doc(root: &Path, args: &[&str], success: bool) -> (Value, usize) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_axiom"));
    command.arg("doc").args(args);
    let (status, out, err) = process::run(command, root);
    assert_eq!(
        status.success(),
        success,
        "doc {args:?}: {status}\n{err}\n{out}"
    );
    let value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("doc {args:?}: {e}\n{out}\n{err}"));
    (value, out.len())
}

fn query(root: &Path, args: &[&str]) -> Value {
    let args = [args, &["--path", "main.ax", "--json"]].concat();
    let (value, _) = doc(root, &args, true);
    assert_eq!(value["schema"], "axiom.doc.query.v1");
    value
}

#[test]
fn search_defaults_to_the_embedded_library_and_limits_after_ranking() {
    let root = temp::temp_folder();
    let (value, _) = doc(
        &root,
        &[
            "search", "clamp", "--module", "std_math", "--limit", "1", "--json",
        ],
        true,
    );
    assert_eq!(value["schema"], "axiom.doc.query.v1");
    let rows = value["results"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["path"], "std_math::clamp");
    assert_eq!(rows[0]["metadata"]["returns"], "Option<i64>");
}

#[test]
fn search_reports_the_total_before_the_default_twenty_result_limit() {
    let mut source = String::from("module numbers\n");
    for n in 0..21 {
        source.push_str(&format!("pub fn number_{n}() -> u64 {{ {n} }}\n"));
    }
    let root = project(&source);
    let matches = query(&root, &["search", "number"]);
    assert_eq!(matches["total"], 21);
    assert_eq!(matches["results"].as_array().unwrap().len(), 20);
    assert_eq!(matches["truncated"], true);
}

#[test]
fn search_combines_type_effect_and_visibility_filters() {
    let root = project(
        r#"module guide
pub fn copy_number(x: u64) -> u64 { x }
priv fn copy_secret(x: u64) -> u64 { x }
pub fn copy_logged(x: u64) -> u64 uses { Io } { x }
pub fn from_flag(x: bool) -> u64 { if x { 1 } else { 0 } }
pub fn to_flag(x: u64) -> bool { x > 0 }
"#,
    );
    let pure = [
        "search",
        "--kind",
        "fn",
        "--module",
        "guide",
        "--input",
        "u64",
        "--returns",
        "u64",
        "--pure",
    ];
    let all = query(&root, &pure);
    assert_eq!(all["total"], 2);
    assert_eq!(all["truncated"], false);
    assert_eq!(all["results"][1]["visibility"], "private");
    let public = query(&root, &[&pure[..], &["--public-only"]].concat());
    assert_eq!(public["total"], 1);
    assert_eq!(public["results"][0]["path"], "guide::copy_number");
    let io = query(&root, &["search", "--effect", "Io"]);
    assert_eq!(io["total"], 1);
    assert_eq!(io["results"][0]["path"], "guide::copy_logged");
    let limited = query(&root, &["search", "copy", "--limit", "1"]);
    assert_eq!(limited["total"], 3);
    assert_eq!(limited["truncated"], true);
    assert_eq!(limited["results"].as_array().unwrap().len(), 1);
}

#[test]
fn ambiguous_method_lists_candidates_and_exact_path_and_id_agree() {
    let root = project(SHAPES);
    let (failure, _) = doc(
        &root,
        &["show", "width", "--path", "main.ax", "--json"],
        false,
    );
    assert_eq!(failure["schema"], "axiom.doc.query.v1");
    let error = failure["error"].as_str().unwrap();
    for term in ["ambiguous", "shapes::Rect.width", "shapes::Square.width"] {
        assert!(error.contains(term), "{error}");
    }
    let exact = query(&root, &["show", "shapes::Rect.width"]);
    let method = &exact["results"][0];
    assert_eq!(method["parent"], "Rect");
    let id = method["id"].as_str().unwrap();
    assert_eq!(query(&root, &["show", id]), exact);
}

#[test]
fn related_connects_struct_and_method_by_index_id_in_both_directions() {
    let root = project(SHAPES);
    let structs = query(&root, &["search", "Rect", "--kind", "struct"]);
    assert_eq!(structs["total"], 1);
    let rect = &structs["results"][0];
    let method = query(&root, &["show", "shapes::Rect.width"]);
    let width = &method["results"][0];
    for (from, to) in [(rect, width), (width, rect)] {
        let result = query(&root, &["related", from["id"].as_str().unwrap()]);
        assert_eq!(result["id"], from["id"]);
        let rows = result["results"].as_array().unwrap();
        assert!(rows.contains(to), "{result}");
        assert!(!rows.iter().any(|s| s["parent"] == "Square"), "{result}");
    }
    let context = query(
        &root,
        &[
            "context",
            rect["id"].as_str().unwrap(),
            "--level",
            "deep",
            "--budget",
            "8000",
        ],
    );
    let rows = context["results"].as_array().unwrap();
    assert_eq!(&rows[0], rect);
    assert!(rows[1..].contains(width));
}

#[test]
fn examples_return_original_lines_without_running_the_failing_assertion() {
    let root = project(IDENTITY);
    let examples = query(&root, &["examples", "guide::identity"]);
    let rows = examples["results"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["line"], 4);
    assert_eq!(rows[0]["language"], "axiom");
    assert_eq!(
        rows[0]["code"].as_str().unwrap().trim(),
        "assert_eq(identity(7), 8);"
    );
}

#[test]
fn verify_is_opt_in_for_index_and_contracts() {
    let root = project(IDENTITY);
    let declared = query(&root, &["contracts", "identity"]);
    let contract = &declared["results"][0];
    assert_eq!(contract["requires"], json!(["x > 0"]));
    assert_eq!(contract["ensures"], json!(["|r| r == x"]));
    assert_eq!(contract["verification"], "not_checked");

    let (index, _) = doc(&root, &["main.ax", "--json", "--verify"], true);
    assert_eq!(index["schema"], "axiom.doc.v1");
    let symbol = &index["symbols"][0];
    assert_eq!(symbol["id"], contract["id"]);
    assert_eq!(symbol["verification"], "proven");

    let (checked, _) = doc(
        &root,
        &[
            "contracts",
            "identity",
            "--path",
            "main.ax",
            "--verify",
            "--json",
        ],
        true,
    );
    assert_eq!(checked["schema"], "axiom.doc.query.v1");
    let proof = &checked["results"][0];
    assert_eq!(proof["id"], symbol["id"]);
    assert_eq!(proof["verification"], "proven");
    assert_eq!(proof["ensures"], contract["ensures"]);
}

#[test]
fn context_fits_whole_records_to_the_utf8_json_budget() {
    let root = project(IDENTITY);
    let context = |level: &str, budget: usize| {
        let (value, bytes) = doc(
            &root,
            &[
                "context",
                "identity",
                "--path",
                "main.ax",
                "--level",
                level,
                "--budget",
                &budget.to_string(),
                "--json",
            ],
            true,
        );
        assert_eq!(value["schema"], "axiom.doc.query.v1");
        assert_eq!(value["level"], level);
        assert!(bytes <= budget, "{bytes} > {budget}");
        (value, bytes)
    };
    let full = query(&root, &["show", "identity"]);
    let (deep, size) = context("deep", 4000);
    assert_eq!(deep["results"], full["results"]);
    assert_eq!(deep["truncated"], false);
    assert_eq!(context("deep", size).0, deep);
    let (smaller, _) = context("deep", size - 1);
    assert_eq!(smaller["truncated"], true);
    assert_eq!(smaller["results"], context("detail", 4000).0["results"]);

    let (usage, _) = context("usage", 4000);
    let (summary, _) = context("summary", 4000);
    assert_eq!(
        usage["results"][0]["examples"],
        full["results"][0]["examples"]
    );
    assert!(usage["results"][0].get("docs").is_none());
    assert!(summary["results"][0].get("examples").is_none());
    assert_eq!(summary["results"][0]["id"], full["results"][0]["id"]);
    let (tiny, _) = context("summary", 100);
    assert_eq!(tiny["results"], json!([]));
    assert_eq!(tiny["truncated"], true);

    let (failure, _) = doc(
        &root,
        &[
            "context", "identity", "--path", "main.ax", "--budget", "1", "--json",
        ],
        false,
    );
    assert!(failure["error"].as_str().unwrap().contains("budget"));
}

#[test]
fn proof_verdicts_follow_linked_names_across_modules() {
    let root = project("module guide\nimport alpha;\nimport omega;\nfn plain() -> u64 { 1 }\n");
    for (module, op) in [("alpha", "=="), ("omega", ">")] {
        std::fs::write(
            root.join(format!("{module}.ax")),
            format!(
            "module {module}\npub fn identity(x: u64) -> u64 ensures |r| {{ r {op} x }} {{ x }}\n"
        ),
        )
        .unwrap();
    }
    let (index, _) = doc(&root, &["main.ax", "--json", "--verify"], true);
    let rows = index["symbols"].as_array().unwrap();
    for (path, status) in [
        ("alpha::identity", "proven"),
        ("omega::identity", "proof_failed"),
        ("guide::plain", "unchecked"),
    ] {
        let row = rows.iter().find(|row| row["path"] == path).unwrap();
        assert_eq!(row["verification"], status, "{path}");
    }
}

#[test]
fn related_uses_aliases_even_when_a_real_module_shares_the_alias() {
    let root =
        project("module main\nimport a as alt;\npub fn id(x: alt::Widget) -> u64 { x.val }\n");
    fs::write(
        root.join("a.ax"),
        "module a\npub struct Widget { val: u64 }",
    )
    .unwrap();
    fs::write(
        root.join("alt.ax"),
        "module alt\npub struct Widget { z: bool }",
    )
    .unwrap();
    for entry in ["main.ax", "."] {
        let (v, _) = doc(
            &root,
            &["related", "id", "--path", entry, "--verify", "--json"],
            true,
        );
        assert_eq!(v["results"].as_array().unwrap().len(), 1);
        assert_eq!(v["results"][0]["path"], "a::Widget");
    }
}

#[test]
fn related_excludes_generic_bindings_and_state_labels() {
    let root = project("module a\nstruct T { i:u64 } struct Wrap<T> { v:T } impl<T> Wrap<T> { fn inner(self) -> T { self.v } }\nstruct State { i:u64 } typestate Data { State { f:u64 }, Other { g:u64 } } fn id(x:Data<State>) -> Data<State> {x}");
    for (name, owner) in [("inner", "a::Wrap"), ("id", "a::Data")] {
        let related = query(&root, &["related", name]);
        assert_eq!(related["results"].as_array().unwrap().len(), 1, "{related}");
        assert_eq!(related["results"][0]["path"], owner);
    }
}

#[test]
fn extern_queries_require_ffi_even_without_a_uses_clause() {
    let root = project("module guide\nextern fn labs(x: i64) -> i64;");
    assert_eq!(query(&root, &["search", "--pure"])["total"], 0);
    assert_eq!(
        query(&root, &["search", "--effect", "Ffi"])["results"][0]["name"],
        "labs"
    );
}

#[test]
fn directory_export_survives_query_verb_collisions() {
    let root = temp::temp_folder();
    fs::create_dir(root.join("examples")).unwrap();
    fs::write(root.join("examples/main.ax"), IDENTITY).unwrap();
    let (v, _) = doc(&root, &["examples", "--json"], true);
    assert_eq!(v["schema"], "axiom.doc.v1");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_axiom"));
    cmd.args(["doc", "examples", "-o", "out"]);
    let (status, _, err) = process::run(cmd, &root);
    assert!(status.success(), "{err}");
    assert!(root.join("out/index.html").is_file());
}
